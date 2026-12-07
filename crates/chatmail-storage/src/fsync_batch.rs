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

//! Coalesced directory fsync for `FsyncMode::Optimized` (Dovecot transaction batching).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chatmail_types::{ChatmailError, Result};

use crate::maildir::fsync_dir;
use crate::storage_policy::FsyncMode;

const BATCH_DELAY: Duration = Duration::from_millis(50);

/// When coalescing this many or more dirty directories on Linux, issue one `syncfs(2)`
/// per unique filesystem device instead of looping `fsync(dir)` per recipient.
#[cfg(target_os = "linux")]
const SYNCFS_BATCH_THRESHOLD: usize = 4;

#[derive(Debug)]
struct FsyncCoordinatorInner {
    mode: FsyncMode,
    pending_dirs: Mutex<HashSet<PathBuf>>,
    flush_scheduled: AtomicBool,
}

/// Applies per-file and per-directory durability according to [`FsyncMode`].
#[derive(Debug, Clone)]
pub struct FsyncCoordinator {
    inner: Arc<FsyncCoordinatorInner>,
}

impl FsyncCoordinator {
    pub fn new(mode: FsyncMode) -> Self {
        Self {
            inner: Arc::new(FsyncCoordinatorInner {
                mode,
                pending_dirs: Mutex::new(HashSet::new()),
                flush_scheduled: AtomicBool::new(false),
            }),
        }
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

    pub async fn commit_directory(&self, dir: &Path) -> Result<()> {
        match self.inner.mode {
            FsyncMode::Always => fsync_dir(dir).await,
            FsyncMode::Never => Ok(()),
            FsyncMode::Optimized => {
                self.defer_directories(std::slice::from_ref(&dir.to_path_buf()));
                Ok(())
            }
        }
    }

    /// Coalesce a batch of directories (e.g. multi-recipient group fan-out) in one lock acquisition.
    pub async fn commit_directories(&self, dirs: &[PathBuf]) -> Result<()> {
        if dirs.is_empty() {
            return Ok(());
        }
        match self.inner.mode {
            FsyncMode::Never => Ok(()),
            FsyncMode::Always => {
                let owned = dirs.to_vec();
                tokio::task::spawn_blocking(move || fsync_dirs_blocking(&owned))
                    .await
                    .map_err(|e| ChatmailError::storage(format!("fsync join: {e}")))?
            }
            FsyncMode::Optimized => {
                self.defer_directories(dirs);
                Ok(())
            }
        }
    }

    fn defer_directories(&self, dirs: &[PathBuf]) {
        if let Ok(mut pending) = self.inner.pending_dirs.lock() {
            for dir in dirs {
                pending.insert(dir.clone());
            }
        }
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
                    let has_more = inner
                        .pending_dirs
                        .lock()
                        .map(|g| !g.is_empty())
                        .unwrap_or(false);
                    if !has_more {
                        inner.flush_scheduled.store(false, Ordering::Release);
                        // Double-check after clearing the flag so concurrent arrivals are never missed.
                        let raced = inner
                            .pending_dirs
                            .lock()
                            .map(|g| !g.is_empty())
                            .unwrap_or(false);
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

    /// Flush all deferred directory fsyncs (tests and explicit batch boundaries).
    pub async fn flush_pending(&self) -> Result<()> {
        flush_pending_inner(&self.inner).await
    }

    #[cfg(test)]
    pub async fn pending_count(&self) -> usize {
        self.inner.pending_dirs.lock().map(|g| g.len()).unwrap_or(0)
    }
}

#[cfg(target_os = "linux")]
fn fsync_dirs_blocking(dirs: &[PathBuf]) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::AsRawFd;

    if dirs.len() >= SYNCFS_BATCH_THRESHOLD {
        // Group by filesystem device ID (`st_dev`) and flush each filesystem ONCE via `syncfs(2)`.
        // On ext4/XFS, looping `fsync()` across 100+ recipient `new/` directories while IMAP clients
        // concurrently unlink messages triggers up to K serial jbd2 journal commits + disk cache
        // barriers (stalling concurrent `fdatasync()` calls for >100 ms and amplifying disk writes).
        // `syncfs(2)` guarantees durability of every linked directory entry on that filesystem in
        // a single commit. Fall back to per-directory `sync_all()` if `syncfs` is blocked (e.g. seccomp).
        let mut synced_devs: HashSet<u64> = HashSet::new();
        let mut fallback_dirs: Vec<&PathBuf> = Vec::new();
        for dir in dirs {
            let meta = match std::fs::metadata(dir) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(ChatmailError::from(e)),
            };
            let dev = meta.dev();
            if synced_devs.contains(&dev) {
                continue;
            }
            match std::fs::File::open(dir) {
                Ok(f) => {
                    // SAFETY: `f` is an open directory fd owned for the duration of this call.
                    let rc = unsafe { libc::syncfs(f.as_raw_fd()) };
                    if rc == 0 {
                        synced_devs.insert(dev);
                    } else {
                        fallback_dirs.push(dir);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ChatmailError::from(e)),
            }
        }
        for dir in fallback_dirs {
            match std::fs::File::open(dir) {
                Ok(f) => {
                    let _ = f.sync_all();
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ChatmailError::from(e)),
            }
        }
        return Ok(());
    }

    for dir in dirs {
        match std::fs::File::open(dir) {
            Ok(f) => {
                let _ = f.sync_all();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(ChatmailError::from(e)),
        }
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn fsync_dirs_blocking(dirs: &[PathBuf]) -> Result<()> {
    for dir in dirs {
        match std::fs::File::open(dir) {
            Ok(f) => {
                let _ = f.sync_all();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(ChatmailError::from(e)),
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn fsync_dirs_blocking(_dirs: &[PathBuf]) -> Result<()> {
    Ok(())
}

async fn flush_pending_inner(inner: &FsyncCoordinatorInner) -> Result<()> {
    let dirs: Vec<PathBuf> = inner
        .pending_dirs
        .lock()
        .map(|mut g| g.drain().collect())
        .unwrap_or_default();
    if dirs.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || fsync_dirs_blocking(&dirs))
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

        // Large batch (>= SYNCFS_BATCH_THRESHOLD on Linux) flushes all dirs cleanly.
        let mut many_dirs = Vec::new();
        for i in 0..8 {
            let d = tmp.path().join(format!("u{i}/new"));
            tokio::fs::create_dir_all(&d).await.unwrap();
            many_dirs.push(d);
        }
        coord.commit_directories(&many_dirs).await.unwrap();
        assert_eq!(coord.pending_count().await, 8);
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
