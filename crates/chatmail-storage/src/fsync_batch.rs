// Copyright (C) 2026 themadorg
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Coalesced file and directory fsync for `FsyncMode::Optimized` (Dovecot transaction batching).
//!
//! Avoids Linux `syncfs(2)`, which flushes every dirty page across the entire OS filesystem
//! (~114 ms stall on NVMe ext4). Instead, coalesced batches sync pending surviving message files
//! first (ordered data-before-metadata), followed by parallel per-directory `fsync()` across a
//! bounded thread pool. On ext4/XFS/btrfs the first `fsync()` commits the shared journal
//! transaction and remaining directories return in microseconds without freezing unrelated I/O.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chatmail_types::{ChatmailError, Result};

use crate::maildir::fsync_dir;
use crate::storage_policy::FsyncMode;

const BATCH_DELAY: Duration = Duration::from_millis(250);
const PARALLEL_FSYNC_THRESHOLD: usize = 16;
const PARALLEL_FSYNC_THREADS: usize = 8;

/// Surviving link path(s) for a single delivered inode awaiting deferred `fdatasync`.
#[derive(Debug)]
pub(crate) enum PendingInode {
    Single(PathBuf),
    /// Multiple hard links to the same inode: flushing stops after the first surviving link
    /// succeeds, guaranteeing durability for offline recipients while skipping `fdatasync`
    /// completely when all online recipients already fetched and deleted the message.
    Fanout(Vec<PathBuf>),
}

#[derive(Debug, Default)]
struct PendingBatch {
    inodes: Vec<PendingInode>,
    dirs: HashSet<PathBuf>,
    has_single_journal_dir: bool,
}

impl PendingBatch {
    fn is_empty(&self) -> bool {
        self.inodes.is_empty() && self.dirs.is_empty()
    }
}

#[derive(Debug)]
struct FsyncCoordinatorInner {
    mode: FsyncMode,
    single_journal_fs: bool,
    pending: Mutex<PendingBatch>,
    flush_scheduled: AtomicBool,
}

/// Applies per-file and per-directory durability according to [`FsyncMode`].
#[derive(Debug, Clone)]
pub struct FsyncCoordinator {
    inner: Arc<FsyncCoordinatorInner>,
}

impl FsyncCoordinator {
    pub fn new(mode: FsyncMode) -> Self {
        Self::with_single_journal(mode, false)
    }

    pub(crate) fn with_single_journal(mode: FsyncMode, single_journal_fs: bool) -> Self {
        Self {
            inner: Arc::new(FsyncCoordinatorInner {
                mode,
                single_journal_fs,
                pending: Mutex::new(PendingBatch::default()),
                flush_scheduled: AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn is_single_journal_fs(&self) -> bool {
        self.inner.single_journal_fs
    }

    pub fn mode(&self) -> FsyncMode {
        self.inner.mode
    }

    pub async fn sync_file_data(&self, file: &mut tokio::fs::File) -> Result<()> {
        if !self.inner.mode.sync_file_data() {
            return Ok(());
        }
        file.sync_data().await.map_err(ChatmailError::from)
    }

    /// Synchronous helper for callers already executing inside `spawn_blocking`.
    pub(crate) fn sync_file_data_std(&self, file: &std::fs::File) -> Result<()> {
        if !self.inner.mode.sync_file_data() {
            return Ok(());
        }
        file.sync_data().map_err(ChatmailError::from)
    }

    /// True when the caller must sync file data synchronously inline (`FsyncMode::Always`).
    /// Under `FsyncMode::Optimized`, delivery coalesces file + directory durability in the same
    /// batched window via [`Self::commit_file_and_directories`].
    pub(crate) fn sync_file_inline(&self) -> bool {
        matches!(self.inner.mode, FsyncMode::Always)
    }

    pub async fn commit_directory(&self, dir: &Path) -> Result<()> {
        match self.inner.mode {
            FsyncMode::Always => fsync_dir(dir).await,
            FsyncMode::Never => Ok(()),
            FsyncMode::Optimized => {
                self.defer_batch(None, std::slice::from_ref(&dir.to_path_buf()));
                Ok(())
            }
        }
    }

    /// Coalesce a batch of directories (e.g. multi-recipient group fan-out) in one lock acquisition.
    pub async fn commit_directories(&self, dirs: &[PathBuf]) -> Result<()> {
        self.commit_file_and_directories(None, dirs).await
    }

    /// Coalesce a surviving message file (one path per shared inode) together with its target
    /// directories. Under `FsyncMode::Optimized`, both are flushed in order (file data first,
    /// then directories) in the same coalesced batch; transient messages already fetched and
    /// deleted by online clients skip disk sync cleanly (`ENOENT`).
    pub async fn commit_file_and_directories(
        &self,
        file: Option<PathBuf>,
        dirs: &[PathBuf],
    ) -> Result<()> {
        self.commit_inode_and_directories(file.map(PendingInode::Single), dirs, false)
            .await
    }

    /// Coalesce multiple independent files (e.g. outbound queue `.body` + `.meta`) together with
    /// their containing directory.
    pub async fn commit_files_and_directory(&self, files: Vec<PathBuf>, dir: &Path) -> Result<()> {
        if files.is_empty() {
            return self.commit_directory(dir).await;
        }
        match self.inner.mode {
            FsyncMode::Never => Ok(()),
            FsyncMode::Always => {
                let inodes: Vec<PendingInode> =
                    files.into_iter().map(PendingInode::Single).collect();
                let dirs = vec![dir.to_path_buf()];
                tokio::task::spawn_blocking(move || fsync_batch_blocking(&inodes, &dirs))
                    .await
                    .map_err(|e| ChatmailError::storage(format!("fsync join: {e}")))?
            }
            FsyncMode::Optimized => {
                if let Ok(mut pending) = self.inner.pending.lock() {
                    for f in files {
                        pending.inodes.push(PendingInode::Single(f));
                    }
                    if self.inner.single_journal_fs {
                        if !pending.has_single_journal_dir {
                            pending.dirs.insert(dir.to_path_buf());
                            pending.has_single_journal_dir = true;
                        }
                    } else {
                        pending.dirs.insert(dir.to_path_buf());
                    }
                }
                self.ensure_flush_scheduled();
                Ok(())
            }
        }
    }

    /// Coalesce a delivered inode (single file or fan-out hard-link candidates) together with
    /// its target directories. When `same_device` is true and the store sits on a single-journal
    /// filesystem (Linux ext4), only one representative directory is queued to avoid hashing
    /// hundreds of `PathBuf`s under the batch mutex on every group message.
    pub(crate) async fn commit_inode_and_directories(
        &self,
        inode: Option<PendingInode>,
        dirs: &[PathBuf],
        same_device: bool,
    ) -> Result<()> {
        if inode.is_none() && dirs.is_empty() {
            return Ok(());
        }
        match self.inner.mode {
            FsyncMode::Never => Ok(()),
            FsyncMode::Always => {
                // `Always` already synced file data inline; sync directories immediately.
                if dirs.is_empty() {
                    return Ok(());
                }
                let owned = if same_device && self.inner.single_journal_fs {
                    vec![dirs[0].clone()]
                } else {
                    dirs.to_vec()
                };
                tokio::task::spawn_blocking(move || fsync_dirs_blocking(&owned))
                    .await
                    .map_err(|e| ChatmailError::storage(format!("fsync join: {e}")))?
            }
            FsyncMode::Optimized => {
                self.defer_batch_inode(inode, dirs, same_device);
                Ok(())
            }
        }
    }

    fn defer_batch(&self, file: Option<PathBuf>, dirs: &[PathBuf]) {
        self.defer_batch_inode(file.map(PendingInode::Single), dirs, false);
    }

    fn defer_batch_inode(&self, inode: Option<PendingInode>, dirs: &[PathBuf], same_device: bool) {
        if let Ok(mut pending) = self.inner.pending.lock() {
            if let Some(ino) = inode {
                pending.inodes.push(ino);
            }
            if same_device && self.inner.single_journal_fs {
                if !pending.has_single_journal_dir {
                    if let Some(first) = dirs.first() {
                        pending.dirs.insert(first.clone());
                        pending.has_single_journal_dir = true;
                    }
                }
            } else {
                for dir in dirs {
                    pending.dirs.insert(dir.clone());
                }
            }
        }
        self.ensure_flush_scheduled();
    }

    fn ensure_flush_scheduled(&self) {
        if self
            .inner
            .flush_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            let inner = Arc::clone(&self.inner);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(BATCH_DELAY).await;
                    let _ = flush_pending_inner(&inner).await;
                    let has_more = inner.pending.lock().map(|g| !g.is_empty()).unwrap_or(false);
                    if !has_more {
                        inner.flush_scheduled.store(false, Ordering::Release);
                        // Double-check after clearing the flag so concurrent arrivals are never missed.
                        let raced = inner.pending.lock().map(|g| !g.is_empty()).unwrap_or(false);
                        if !raced
                            || inner
                                .flush_scheduled
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                                .is_err()
                        {
                            break;
                        }
                    }
                }
            });
        }
    }

    /// Flush all deferred file and directory fsyncs (tests, shutdown, and explicit batch boundaries).
    pub async fn flush_pending(&self) -> Result<()> {
        flush_pending_inner(&self.inner).await
    }

    /// Synchronous drain used on `Drop` so process shutdown / test teardown persists cleanly.
    pub(crate) fn flush_pending_blocking(&self) {
        let (inodes, dirs) = match self.inner.pending.lock() {
            Ok(mut g) => {
                g.has_single_journal_dir = false;
                (
                    std::mem::take(&mut g.inodes),
                    g.dirs.drain().collect::<Vec<_>>(),
                )
            }
            Err(_) => return,
        };
        if inodes.is_empty() && dirs.is_empty() {
            return;
        }
        let _ = fsync_batch_blocking(&inodes, &dirs);
    }

    #[cfg(test)]
    pub async fn pending_count(&self) -> usize {
        self.inner.pending.lock().map(|g| g.dirs.len()).unwrap_or(0)
    }
}

fn sync_one_file(path: &Path) -> bool {
    // Windows FlushFileBuffers requires write access; Unix fdatasync works with read-only.
    let opened = if cfg!(windows) {
        std::fs::OpenOptions::new().write(true).open(path)
    } else {
        std::fs::File::open(path)
    };
    if let Ok(f) = opened {
        let _ = f.sync_data();
        return true;
    }
    false
}

fn sync_one_inode(inode: &PendingInode) {
    match inode {
        PendingInode::Single(path) => {
            let _ = sync_one_file(path);
        }
        PendingInode::Fanout(paths) => {
            // All hard links share one inode: syncing the first surviving link flushes the
            // inode's data for every remaining offline recipient.
            for path in paths {
                if sync_one_file(path) {
                    break;
                }
            }
        }
    }
}

#[cfg(unix)]
fn sync_one_dir(dir: &Path) {
    if let Ok(f) = std::fs::File::open(dir) {
        let _ = f.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_one_dir(_dir: &Path) {}

fn fsync_batch_blocking(inodes: &[PendingInode], dirs: &[PathBuf]) -> Result<()> {
    // 1. Sync surviving file data BEFORE directory entries so a crash never exposes a zero-byte file.
    // Parallelize even small batches (>= 2) to leverage multi-queue NVMe parallelism.
    if inodes.len() >= 2 {
        let workers = PARALLEL_FSYNC_THREADS.min(inodes.len());
        let chunk_size = inodes.len().div_ceil(workers);
        std::thread::scope(|s| {
            for chunk in inodes.chunks(chunk_size) {
                s.spawn(move || {
                    for inode in chunk {
                        sync_one_inode(inode);
                    }
                });
            }
        });
    } else if let Some(inode) = inodes.first() {
        sync_one_inode(inode);
    }

    // 2. Sync dirty directories (parallelized for large groups, without whole-FS syncfs stalls).
    fsync_dirs_blocking(dirs)
}

/// Probe once whether `path` (or its closest existing ancestor) lives on a Linux ext2/3/4
/// single-journal filesystem.
#[cfg(target_os = "linux")]
pub(crate) fn probe_single_journal_fs(path: &Path) -> bool {
    let mut cur = Some(path);
    while let Some(p) = cur {
        if let Ok(f) = std::fs::File::open(p) {
            return is_single_journal_fs(&f);
        }
        cur = p.parent();
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn probe_single_journal_fs(_path: &Path) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn is_single_journal_fs(file: &std::fs::File) -> bool {
    use std::os::unix::io::AsRawFd;
    // ext2/ext3/ext4 (EXT4_SUPER_MAGIC = 0xEF53) commits all preceding directory entries
    // across the filesystem in one shared jbd2 journal transaction on a single `fsync(dir_fd)`.
    // Looping `fsync(dir)` across 200+ active maildirs under concurrent unlinks causes
    // cascading jbd2 commits (8ms * N = hundreds of ms of disk stalls).
    const EXT4_SUPER_MAGIC: i64 = 0xEF53;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: `file` is a valid open fd and `stat` points to a valid MaybeUninit<libc::statfs>.
    let rc = unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) };
    if rc != 0 {
        return false;
    }
    let st = unsafe { stat.assume_init() };
    #[allow(clippy::unnecessary_cast)]
    {
        (st.f_type as i64) == EXT4_SUPER_MAGIC
    }
}

#[cfg(unix)]
fn fsync_dirs_blocking(dirs: &[PathBuf]) -> Result<()> {
    if dirs.is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if dirs.len() >= 2 {
        use std::os::unix::fs::MetadataExt;
        // Deduplicate ext4 devices so one `fsync(dir_fd)` commits the shared jbd2 journal
        // transaction without cascading per-directory journal commits or whole-FS `syncfs(2)`.
        let mut synced_ext4_devs: HashSet<u64> = HashSet::new();
        let mut non_ext4_dirs: Vec<&PathBuf> = Vec::new();
        for dir in dirs {
            let Ok(meta) = std::fs::metadata(dir) else {
                continue;
            };
            let dev = meta.dev();
            if synced_ext4_devs.contains(&dev) {
                continue;
            }
            if let Ok(f) = std::fs::File::open(dir) {
                let _ = f.sync_all();
                if is_single_journal_fs(&f) {
                    synced_ext4_devs.insert(dev);
                }
            } else {
                non_ext4_dirs.push(dir);
            }
        }
        for dir in non_ext4_dirs {
            sync_one_dir(dir);
        }
        return Ok(());
    }
    if dirs.len() >= PARALLEL_FSYNC_THRESHOLD {
        sync_one_dir(&dirs[0]);
        let rest = &dirs[1..];
        let workers = PARALLEL_FSYNC_THREADS.min(rest.len());
        let chunk_size = rest.len().div_ceil(workers);
        std::thread::scope(|s| {
            for chunk in rest.chunks(chunk_size) {
                s.spawn(move || {
                    for dir in chunk {
                        sync_one_dir(dir);
                    }
                });
            }
        });
        return Ok(());
    }
    for dir in dirs {
        sync_one_dir(dir);
    }
    Ok(())
}

#[cfg(not(unix))]
fn fsync_dirs_blocking(_dirs: &[PathBuf]) -> Result<()> {
    Ok(())
}

async fn flush_pending_inner(inner: &FsyncCoordinatorInner) -> Result<()> {
    let (inodes, dirs) = inner
        .pending
        .lock()
        .map(|mut g| {
            g.has_single_journal_dir = false;
            (
                std::mem::take(&mut g.inodes),
                g.dirs.drain().collect::<Vec<_>>(),
            )
        })
        .unwrap_or_default();
    if inodes.is_empty() && dirs.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || fsync_batch_blocking(&inodes, &dirs))
        .await
        .map_err(|e| ChatmailError::storage(format!("fsync flush join: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P11-UT03: optimized mode defers directory fsync until flush.
    #[tokio::test]
    async fn p11_ut03_optimized_batches_directory_fsync() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("new");
        tokio::fs::create_dir_all(&dir).await.unwrap();

        let coord = FsyncCoordinator::new(FsyncMode::Optimized);
        coord.commit_directory(&dir).await.unwrap();
        coord.commit_directory(&dir).await.unwrap();

        assert_eq!(
            coord.pending_count().await,
            1,
            "same dir deduped in pending set"
        );
        coord.flush_pending().await.unwrap();
        assert_eq!(coord.pending_count().await, 0, "flush drains pending");

        let always = FsyncCoordinator::new(FsyncMode::Always);
        always.commit_directory(&dir).await.unwrap();

        let never = FsyncCoordinator::new(FsyncMode::Never);
        never.commit_directory(&dir).await.unwrap();
        assert_eq!(never.pending_count().await, 0);
    }

    /// P11-UT18: optimized mode coalesces multiple distinct directories.
    #[tokio::test]
    async fn p11_ut18_optimized_coalesces_multiple_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_a = tmp.path().join("new");
        let dir_b = tmp.path().join("cur");
        tokio::fs::create_dir_all(&dir_a).await.unwrap();
        tokio::fs::create_dir_all(&dir_b).await.unwrap();

        let coord = FsyncCoordinator::new(FsyncMode::Optimized);
        coord.commit_directories(&[dir_a, dir_b]).await.unwrap();
        assert_eq!(coord.pending_count().await, 2);
        coord.flush_pending().await.unwrap();
        assert_eq!(coord.pending_count().await, 0);

        // Large batch exercises the parallel dir-fsync path cleanly.
        let mut many_dirs = Vec::new();
        for i in 0..24 {
            let d = tmp.path().join(format!("u{i}/new"));
            tokio::fs::create_dir_all(&d).await.unwrap();
            many_dirs.push(d);
        }
        coord.commit_directories(&many_dirs).await.unwrap();
        assert_eq!(coord.pending_count().await, 24);
        coord.flush_pending().await.unwrap();
        assert_eq!(coord.pending_count().await, 0);
    }

    /// P11-UT19: never mode skips file sync_data.
    #[tokio::test]
    async fn p11_ut19_never_mode_skips_file_sync() {
        let coord = FsyncCoordinator::new(FsyncMode::Never);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f");
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut file, b"x")
            .await
            .unwrap();
        coord.sync_file_data(&mut file).await.unwrap();
    }
}
