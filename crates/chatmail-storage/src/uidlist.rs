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

//! Persistent per-mailbox UID index, modeled on Dovecot's `dovecot-uidlist`.
//!
//! The positional UID scheme (`uid = listing_position`) is cheap but fragile: deleting a message
//! renumbers every UID after it, which violates IMAP's promise that a UID is stable for the life
//! of a mailbox (`UIDVALIDITY`). It also forces a full `readdir` + per-file `stat` on every
//! listing.
//!
//! This module mirrors Dovecot's approach:
//!
//! * A text index file (`chatmail-uidlist`) at the maildir root maps each message's stable base id
//!   (without its `:2,FLAGS` / Windows `!2,FLAGS` suffix) to a permanent UID plus cached
//!   `size` and `internal_date`.
//! * UIDs are handed out from a monotonic `next_uid` counter and **never reused**, so deletions
//!   leave gaps instead of renumbering survivors.
//! * On sync we still `readdir` `new/` and `cur/` to discover the current file set, but we only
//!   `stat` files we have never seen before — known messages reuse the cached metadata.
//! * Under `FsyncMode::Optimized`, multi-recipient deliveries and batch deletes coalesce their
//!   append/tombstone writes in RAM and flush them in parallel on a 40 ms timer (and synchronously
//!   on `sync()` / `Drop`), eliminating O(K) hot-path file opens/writes/compactions during large
//!   group bursts while preserving monotonic `UIDNEXT`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, UNIX_EPOCH};

use chatmail_types::{ChatmailError, Result};
use dashmap::{DashMap, DashSet};

use crate::maildir::MaildirPaths;
use crate::maildir_message::{split_maildir_filename, MaildirFlags, StoredMessage};
use crate::storage_policy::FsyncMode;

/// Index filename at the maildir root (alongside `new/`, `cur/`, `tmp/`).
const UIDLIST_FILE: &str = "chatmail-uidlist";
/// Unique counter for atomic-write staging names inside `tmp/` so concurrent `sync()` and
/// background coalesced flushes never collide on the same temp file.
static UIDLIST_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
/// File format version (header first token).
const UIDLIST_VERSION: u32 = 1;
/// Constant UIDVALIDITY: UIDs are globally stable, so validity never needs to change.
const UID_VALIDITY: u32 = 1;
/// Compact the append-only uidlist after this many delete tombstones accumulate.
const TOMBSTONE_COMPACT_THRESHOLD: usize = 64;
/// Coalescing window for background uidlist flushes under `FsyncMode::Optimized`.
/// Keeps hot group bursts free of mid-burst ext4 rename storms while persisting sub-second
/// (and synchronously on `sync()` / `Drop`).
const FLUSH_DELAY: Duration = Duration::from_millis(250);
const PARALLEL_IO_THRESHOLD: usize = 16;
const PARALLEL_IO_THREADS: usize = 8;

/// One persisted record: a stable UID plus cached metadata so re-listing can skip `stat`.
#[derive(Debug, Clone)]
struct UidRecord {
    uid: u32,
    size: u64,
    internal_secs: u64,
}

/// Parsed contents of a `chatmail-uidlist` file.
#[derive(Debug)]
struct UidListData {
    uid_validity: u32,
    next_uid: u32,
    /// base_id -> record
    records: HashMap<String, UidRecord>,
}

impl Default for UidListData {
    fn default() -> Self {
        Self {
            uid_validity: UID_VALIDITY,
            next_uid: 1,
            records: HashMap::new(),
        }
    }
}

/// A file discovered during a `readdir` pass, before its UID is resolved.
struct PresentFile {
    base_id: String,
    filename: String,
    flags: MaildirFlags,
    size: u64,
    internal_secs: u64,
    is_new: bool,
}

#[derive(Debug, Default)]
struct UidListEntry {
    data: Option<UidListData>,
    uidlist_path: Option<PathBuf>,
    tmp_dir: Option<PathBuf>,
    persisted: bool,
    tombstones: usize,
    /// Buffered append-only lines awaiting background flush under `FsyncMode::Optimized`.
    pending_lines: String,
    /// True when the next flush must rewrite the whole file (initial persist or compaction).
    needs_rewrite: bool,
}

/// Per-mailbox uidlist state plus a dedicated disk I/O lock.
///
/// Lock order is always `io_lock -> entry -> list_cache_shard`. Hot-path `FsyncMode::Optimized`
/// `pre_register` / `remove_batch` only touch `entry` in RAM and never block on `io_lock`.
/// Disk persistence (`sync`, background flush, and `FsyncMode::Always`) acquires `io_lock`
/// before snapshotting `entry`, guaranteeing monotonically ordered on-disk writes.
#[derive(Debug, Default)]
struct UidListSlot {
    entry: StdMutex<UidListEntry>,
    io_lock: StdMutex<()>,
}

#[derive(Debug, Default)]
struct UidListStoreInner {
    inbox_entries: DashMap<String, Arc<UidListSlot>>,
    folder_entries: DashMap<(String, String), Arc<UidListSlot>>,
    dirty_inboxes: DashSet<String>,
    dirty_folders: DashSet<(String, String)>,
    flush_scheduled: AtomicBool,
}

impl UidListStoreInner {
    #[inline]
    fn is_inbox(mailbox: &str) -> bool {
        mailbox.eq_ignore_ascii_case("INBOX")
    }

    fn has_dirty(&self) -> bool {
        !self.dirty_inboxes.is_empty() || !self.dirty_folders.is_empty()
    }
}

/// Serializes uidlist read-modify-write per mailbox with an in-memory cache, O(1) append path,
/// and coalesced background persistence for large-group fan-out bursts.
#[derive(Debug, Clone, Default)]
pub struct UidListStore {
    inner: Arc<UidListStoreInner>,
}

impl UidListStore {
    fn entry_for(&self, user: &str, mailbox: &str) -> Arc<UidListSlot> {
        if UidListStoreInner::is_inbox(mailbox) {
            if let Some(existing) = self.inner.inbox_entries.get(user) {
                return Arc::clone(existing.value());
            }
            return self
                .inner
                .inbox_entries
                .entry(user.to_string())
                .or_insert_with(|| Arc::new(UidListSlot::default()))
                .clone();
        }
        let key = (user.to_string(), mailbox.to_string());
        if let Some(existing) = self.inner.folder_entries.get(&key) {
            return Arc::clone(existing.value());
        }
        self.inner
            .folder_entries
            .entry(key)
            .or_insert_with(|| Arc::new(UidListSlot::default()))
            .clone()
    }

    fn mark_dirty_one(&self, user: &str, mailbox: &str) {
        if UidListStoreInner::is_inbox(mailbox) {
            if !self.inner.dirty_inboxes.contains(user) {
                self.inner.dirty_inboxes.insert(user.to_string());
            }
        } else {
            self.inner
                .dirty_folders
                .insert((user.to_string(), mailbox.to_string()));
        }
        self.ensure_flusher_scheduled();
    }

    fn ensure_flusher_scheduled(&self) {
        if self
            .inner
            .flush_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            let inner = Arc::clone(&self.inner);
            // Only spawn a background timer if a Tokio runtime is active; `Drop` / `flush_all`
            // still drains everything synchronously otherwise.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    loop {
                        tokio::time::sleep(FLUSH_DELAY).await;
                        let inner_io = Arc::clone(&inner);
                        let _ =
                            tokio::task::spawn_blocking(move || flush_dirty_blocking(&inner_io))
                                .await;
                        if !inner.has_dirty() {
                            inner.flush_scheduled.store(false, Ordering::Release);
                            if !inner.has_dirty()
                                || inner
                                    .flush_scheduled
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Relaxed,
                                    )
                                    .is_err()
                            {
                                break;
                            }
                        }
                    }
                });
            } else {
                self.inner.flush_scheduled.store(false, Ordering::Release);
            }
        }
    }

    /// Synchronously flush all buffered uidlist updates (called on `MailboxStore` drop/shutdown).
    pub(crate) fn flush_all_blocking(&self) {
        flush_dirty_blocking(&self.inner);
    }

    /// Ensure an entry is hydrated from disk, loading in `spawn_blocking` only when cold.
    async fn ensure_loaded(slot: &Arc<UidListSlot>, paths: &MaildirPaths) -> Result<()> {
        {
            let g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
            if g.data.is_some() {
                return Ok(());
            }
        }
        let uidlist_path = paths.root.join(UIDLIST_FILE);
        let p_io = uidlist_path.clone();
        let (exists, loaded) =
            tokio::task::spawn_blocking(move || -> Result<(bool, UidListData)> {
                let exists = p_io.exists();
                let data = read_uidlist_blocking(&p_io)?;
                Ok((exists, data))
            })
            .await
            .map_err(|e| ChatmailError::storage(format!("uidlist load join: {e}")))??;

        let mut g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
        if g.data.is_none() {
            g.data = Some(loaded);
            g.uidlist_path = Some(uidlist_path);
            g.tmp_dir = Some(paths.tmp.clone());
            g.persisted = exists;
            g.tombstones = 0;
        }
        Ok(())
    }

    /// Reconcile the persisted index with the maildir and return the listing with stable UIDs
    /// plus the next UID to assign.
    pub(crate) async fn sync(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
    ) -> Result<(Vec<StoredMessage>, u32)> {
        let slot = self.entry_for(user, mailbox);
        Self::ensure_loaded(&slot, paths).await?;

        // Snapshot known base_ids AND `pre_scan_next_uid` so `readdir` only stats unknown files
        // and reconciliation never prunes a message pre-registered concurrently during `readdir`.
        let (known_meta, pre_scan_next_uid): (HashMap<String, (u64, u64)>, u32) = {
            let g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
            let data = g.data.as_ref().expect("uidlist initialized");
            (
                data.records
                    .iter()
                    .map(|(k, v)| (k.clone(), (v.size, v.internal_secs)))
                    .collect(),
                data.next_uid,
            )
        };

        let new_dir = paths.new.clone();
        let cur_dir = paths.cur.clone();
        let (present, seen_ids) =
            tokio::task::spawn_blocking(move || -> Result<(Vec<PresentFile>, HashSet<String>)> {
                let mut present = Vec::new();
                let mut seen_ids = HashSet::new();
                for (in_cur, dir) in [(false, &new_dir), (true, &cur_dir)] {
                    let rd = match std::fs::read_dir(dir) {
                        Ok(rd) => rd,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(ChatmailError::from(e)),
                    };
                    for ent in rd {
                        let ent = match ent {
                            Ok(e) => e,
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(e) => return Err(ChatmailError::from(e)),
                        };
                        let ft = match ent.file_type() {
                            Ok(ft) => ft,
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(e) => return Err(ChatmailError::from(e)),
                        };
                        if !ft.is_file() {
                            continue;
                        }
                        let filename = ent.file_name().to_string_lossy().into_owned();
                        let (base_ref, mut flags) = split_maildir_filename(&filename);
                        if in_cur && !flags.seen {
                            flags.seen = true;
                        }
                        let base_id = base_ref.to_string();
                        seen_ids.insert(base_id.clone());

                        // Dovecot's win: only stat files we have never indexed.
                        // Skip files concurrently unlinked between `readdir` and `metadata`.
                        let (size, internal_secs, is_new) = match known_meta.get(&base_id) {
                            Some(&(s, t)) => (s, t, false),
                            None => {
                                let meta = match ent.metadata() {
                                    Ok(m) => m,
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                                    Err(e) => return Err(ChatmailError::from(e)),
                                };
                                let secs = meta
                                    .modified()
                                    .ok()
                                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);
                                (meta.len(), secs, true)
                            }
                        };
                        present.push(PresentFile {
                            base_id,
                            filename,
                            flags,
                            size,
                            internal_secs,
                            is_new,
                        });
                    }
                }
                Ok((present, seen_ids))
            })
            .await
            .map_err(|e| ChatmailError::storage(format!("uidlist readdir join: {e}")))??;

        let uidlist_path = paths.root.join(UIDLIST_FILE);
        let (out, next_uid, should_flush) = {
            let mut g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
            let UidListEntry {
                data: data_slot,
                uidlist_path: path_slot,
                tmp_dir: tmp_slot,
                pending_lines,
                needs_rewrite,
                ..
            } = &mut *g;
            *path_slot = Some(uidlist_path);
            *tmp_slot = Some(paths.tmp.clone());
            let mut dirty = *needs_rewrite || !pending_lines.is_empty();
            let data = data_slot.as_mut().expect("uidlist initialized");

            // Expunged files: drop records that existed before our scan and are no longer on disk,
            // but preserve records with `uid >= pre_scan_next_uid` pre-registered concurrently
            // during `readdir` so they keep their immutable RFC 3501 UIDs.
            let before = data.records.len();
            data.records
                .retain(|id, rec| seen_ids.contains(id) || rec.uid >= pre_scan_next_uid);
            if data.records.len() != before {
                dirty = true;
            }

            // Assign UIDs to newly discovered files in arrival order.
            let mut new_files: Vec<&PresentFile> = present
                .iter()
                .filter(|p| p.is_new || !data.records.contains_key(&p.base_id))
                .collect();
            new_files.sort_by(|a, b| {
                a.internal_secs
                    .cmp(&b.internal_secs)
                    .then_with(|| a.base_id.cmp(&b.base_id))
            });
            for p in new_files {
                if data.records.contains_key(&p.base_id) {
                    continue;
                }
                let uid = data.next_uid;
                data.next_uid = data.next_uid.saturating_add(1);
                data.records.insert(
                    p.base_id.clone(),
                    UidRecord {
                        uid,
                        size: p.size,
                        internal_secs: p.internal_secs,
                    },
                );
                dirty = true;
            }

            let next_uid = data.next_uid;
            let mut out: Vec<StoredMessage> = present
                .into_iter()
                .filter_map(|p| {
                    let rec = data.records.get(&p.base_id)?;
                    Some(StoredMessage {
                        uid: rec.uid,
                        base_id: p.base_id,
                        filename: p.filename,
                        size: rec.size,
                        internal_date: UNIX_EPOCH + Duration::from_secs(rec.internal_secs),
                        flags: p.flags,
                    })
                })
                .collect();
            out.sort_by_key(|m| m.uid);

            if dirty {
                *needs_rewrite = true;
                pending_lines.clear();
            }
            (out, next_uid, dirty)
        };

        if should_flush {
            let slot_io = Arc::clone(&slot);
            tokio::task::spawn_blocking(move || flush_slot_blocking(&slot_io))
                .await
                .map_err(|e| ChatmailError::storage(format!("uidlist write join: {e}")))??;
        }

        Ok((out, next_uid))
    }

    /// The mailbox UIDVALIDITY (constant for chatmail; UIDs are globally stable).
    pub fn uid_validity(&self) -> u32 {
        UID_VALIDITY
    }

    /// Eager single-message registration at commit time (1:1 delivery / APPEND).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn pre_register(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
        base_id: &str,
        size: u64,
        internal_secs: u64,
        fsync_mode: FsyncMode,
    ) -> Result<u32> {
        let (uid, _) = self
            .pre_register_with_next(
                user,
                mailbox,
                paths,
                base_id,
                size,
                internal_secs,
                fsync_mode,
            )
            .await?;
        Ok(uid)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn pre_register_with_next(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
        base_id: &str,
        size: u64,
        internal_secs: u64,
        fsync_mode: FsyncMode,
    ) -> Result<(u32, u32)> {
        self.pre_register_with_publish(
            user,
            mailbox,
            paths,
            base_id,
            size,
            internal_secs,
            fsync_mode,
            |_, _| {},
        )
        .await
    }

    /// Assign a monotonic UID and invoke `on_assigned(uid, next_uid)` **while still holding**
    /// the per-mailbox uidlist lock so `MaildirListCache` never publishes a higher UID before
    /// a concurrently-allocated lower UID (RFC 3501 strict ascending UID visibility).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn pre_register_with_publish<F>(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
        base_id: &str,
        size: u64,
        internal_secs: u64,
        fsync_mode: FsyncMode,
        on_assigned: F,
    ) -> Result<(u32, u32)>
    where
        F: FnOnce(u32, u32),
    {
        let slot = self.entry_for(user, mailbox);
        Self::ensure_loaded(&slot, paths).await?;

        let uidlist_path = paths.root.join(UIDLIST_FILE);
        let (uid, next_uid) = {
            let mut g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
            let UidListEntry {
                data: data_slot,
                uidlist_path: path_slot,
                tmp_dir: tmp_slot,
                persisted,
                pending_lines,
                needs_rewrite,
                ..
            } = &mut *g;
            *path_slot = Some(uidlist_path);
            *tmp_slot = Some(paths.tmp.clone());
            let data = data_slot.as_mut().expect("uidlist initialized");

            if let Some(rec) = data.records.get(base_id) {
                let uid = rec.uid;
                let next_uid = data.next_uid;
                on_assigned(uid, next_uid);
                return Ok((uid, next_uid));
            }

            let uid = data.next_uid;
            data.next_uid = data.next_uid.saturating_add(1);
            let next_uid = data.next_uid;
            data.records.insert(
                base_id.to_string(),
                UidRecord {
                    uid,
                    size,
                    internal_secs,
                },
            );
            on_assigned(uid, next_uid);

            if fsync_mode == FsyncMode::Never {
                return Ok((uid, next_uid));
            }

            if *persisted && !*needs_rewrite {
                let _ = writeln!(pending_lines, "{uid} S{size} T{internal_secs} :{base_id}");
            } else {
                *needs_rewrite = true;
                pending_lines.clear();
            }
            (uid, next_uid)
        };

        let slot_io = Arc::clone(&slot);
        tokio::task::spawn_blocking(move || flush_slot_blocking(&slot_io))
            .await
            .map_err(|e| ChatmailError::storage(format!("uidlist write join: {e}")))??;
        Ok((uid, next_uid))
    }

    /// Batch-register `K` multi-recipient deliveries, invoking `on_result(idx, Option<(uid, next_uid)>)`
    /// **while holding each mailbox's uidlist lock** so `MaildirListCache` publishes UIDs in strict
    /// ascending order even under multi-sender concurrent storms:
    /// - Cold mailboxes are hydrated in ONE parallel `spawn_blocking` pass instead of K serial awaits.
    /// - Under `FsyncMode::Optimized`, append lines are buffered in memory and flushed in parallel
    ///   by the 250 ms coalesced writer (and synchronously on `Drop`/`sync`), avoiding K hot-path
    ///   file opens/writes/compactions.
    /// - Under `FsyncMode::Always`, all K updates are flushed in parallel before returning.
    pub(crate) async fn pre_register_batch_with_publish<F>(
        &self,
        mailbox: &str,
        items: &[(&str, &MaildirPaths, &str, u64, u64)],
        fsync_mode: FsyncMode,
        mut on_result: F,
    ) where
        F: FnMut(usize, Option<(u32, u32)>),
    {
        if items.is_empty() {
            return;
        }
        let is_inbox = UidListStoreInner::is_inbox(mailbox);

        // 1. Resolve per-mailbox slots and collect cold entries that need initial disk load.
        let mut slots: Vec<Arc<UidListSlot>> = Vec::with_capacity(items.len());
        let mut cold: Vec<(usize, PathBuf)> = Vec::new();
        for (idx, &(user, paths, _, _, _)) in items.iter().enumerate() {
            let slot = self.entry_for(user, mailbox);
            let is_cold = slot
                .entry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data
                .is_none();
            if is_cold {
                cold.push((idx, paths.root.join(UIDLIST_FILE)));
            }
            slots.push(slot);
        }

        // 2. Load all cold uidlists in ONE parallel blocking batch.
        if !cold.is_empty() {
            let loaded_batch = tokio::task::spawn_blocking(move || {
                if cold.len() >= PARALLEL_IO_THRESHOLD {
                    let workers = PARALLEL_IO_THREADS.min(cold.len());
                    let chunk_size = cold.len().div_ceil(workers);
                    let mut all_res = Vec::with_capacity(cold.len());
                    std::thread::scope(|s| {
                        let handles: Vec<_> = cold
                            .chunks(chunk_size)
                            .map(|chunk| {
                                s.spawn(move || {
                                    chunk
                                        .iter()
                                        .map(|(idx, p)| {
                                            let exists = p.exists();
                                            (*idx, exists, read_uidlist_blocking(p))
                                        })
                                        .collect::<Vec<_>>()
                                })
                            })
                            .collect();
                        for h in handles {
                            if let Ok(part) = h.join() {
                                all_res.extend(part);
                            }
                        }
                    });
                    all_res
                } else {
                    cold.into_iter()
                        .map(|(idx, p)| {
                            let exists = p.exists();
                            (idx, exists, read_uidlist_blocking(&p))
                        })
                        .collect()
                }
            })
            .await
            .unwrap_or_default();

            for (idx, exists, res) in loaded_batch {
                if let Ok(loaded) = res {
                    let &(_, paths, _, _, _) = &items[idx];
                    let mut g = slots[idx].entry.lock().unwrap_or_else(|e| e.into_inner());
                    if g.data.is_none() {
                        g.data = Some(loaded);
                        g.uidlist_path = Some(paths.root.join(UIDLIST_FILE));
                        g.tmp_dir = Some(paths.tmp.clone());
                        g.persisted = exists;
                        g.tombstones = 0;
                    }
                }
            }
        }

        // 3. Allocate UIDs in RAM and publish atomically under each mailbox's lock.
        let mut any_dirty = false;
        let mut sync_slots: Vec<Arc<UidListSlot>> = Vec::new();

        for (idx, &(user, paths, base_id, size, internal_secs)) in items.iter().enumerate() {
            let mut g = slots[idx].entry.lock().unwrap_or_else(|e| e.into_inner());
            let UidListEntry {
                data: data_slot,
                uidlist_path: path_slot,
                tmp_dir: tmp_slot,
                persisted,
                pending_lines,
                needs_rewrite,
                ..
            } = &mut *g;
            let Some(data) = data_slot.as_mut() else {
                on_result(idx, None);
                continue;
            };
            if path_slot.is_none() {
                *path_slot = Some(paths.root.join(UIDLIST_FILE));
                *tmp_slot = Some(paths.tmp.clone());
            }
            if let Some(rec) = data.records.get(base_id) {
                on_result(idx, Some((rec.uid, data.next_uid)));
                continue;
            }
            let uid = data.next_uid;
            data.next_uid = data.next_uid.saturating_add(1);
            let next_uid = data.next_uid;
            data.records.insert(
                base_id.to_string(),
                UidRecord {
                    uid,
                    size,
                    internal_secs,
                },
            );
            on_result(idx, Some((uid, next_uid)));

            match fsync_mode {
                FsyncMode::Never => {}
                FsyncMode::Optimized => {
                    if *persisted && !*needs_rewrite {
                        let _ =
                            writeln!(pending_lines, "{uid} S{size} T{internal_secs} :{base_id}");
                    } else {
                        *needs_rewrite = true;
                        pending_lines.clear();
                    }
                    if is_inbox {
                        if !self.inner.dirty_inboxes.contains(user) {
                            self.inner.dirty_inboxes.insert(user.to_string());
                        }
                    } else {
                        self.inner
                            .dirty_folders
                            .insert((user.to_string(), mailbox.to_string()));
                    }
                    any_dirty = true;
                }
                FsyncMode::Always => {
                    if *persisted && !*needs_rewrite {
                        let _ =
                            writeln!(pending_lines, "{uid} S{size} T{internal_secs} :{base_id}");
                    } else {
                        *needs_rewrite = true;
                        pending_lines.clear();
                    }
                    sync_slots.push(Arc::clone(&slots[idx]));
                }
            }
        }

        if any_dirty {
            self.ensure_flusher_scheduled();
        }

        if !sync_slots.is_empty() {
            let _ = tokio::task::spawn_blocking(move || flush_slots_parallel(&sync_slots)).await;
        }
    }

    /// Remove a batch of expunged base_ids synchronously (direct API / tests / `FsyncMode::Always`).
    #[cfg(test)]
    pub(crate) async fn remove_batch(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
        base_ids: &[&str],
    ) -> Result<()> {
        self.remove_batch_with_mode(user, mailbox, paths, base_ids, FsyncMode::Always)
            .await
    }

    /// Policy-aware batch removal:
    /// - `FsyncMode::Never`: in-memory only.
    /// - `FsyncMode::Optimized`: buffers tombstone (or compaction when mailbox empties / threshold hit)
    ///   and schedules coalesced background flush — ZERO blocking disk I/O on IMAP `STORE \Deleted`!
    /// - `FsyncMode::Always`: persists synchronously immediately.
    pub(crate) async fn remove_batch_with_mode(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
        base_ids: &[&str],
        fsync_mode: FsyncMode,
    ) -> Result<()> {
        if base_ids.is_empty() {
            return Ok(());
        }
        let slot = self.entry_for(user, mailbox);
        {
            let is_cold = slot
                .entry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data
                .is_none();
            if is_cold {
                let uidlist_path = paths.root.join(UIDLIST_FILE);
                if !uidlist_path.exists() {
                    return Ok(());
                }
                Self::ensure_loaded(&slot, paths).await?;
            }
        }

        let mut flush_now = false;
        let mut mark_dirty = false;

        {
            let mut g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
            let UidListEntry {
                data: data_slot,
                uidlist_path: path_slot,
                tmp_dir: tmp_slot,
                persisted,
                tombstones,
                pending_lines,
                needs_rewrite,
            } = &mut *g;
            let Some(data) = data_slot.as_mut() else {
                return Ok(());
            };
            if path_slot.is_none() {
                *path_slot = Some(paths.root.join(UIDLIST_FILE));
                *tmp_slot = Some(paths.tmp.clone());
            }
            let mut removed: Vec<(u32, &str)> = Vec::with_capacity(base_ids.len());
            for id in base_ids {
                if let Some(rec) = data.records.remove(*id) {
                    removed.push((rec.uid, *id));
                }
            }
            if removed.is_empty() {
                return Ok(());
            }
            match fsync_mode {
                FsyncMode::Never => return Ok(()),
                FsyncMode::Optimized => {
                    if !*persisted {
                        *needs_rewrite = true;
                        pending_lines.clear();
                        mark_dirty = true;
                    } else {
                        *tombstones += removed.len();
                        if *needs_rewrite || *tombstones >= TOMBSTONE_COMPACT_THRESHOLD {
                            *needs_rewrite = true;
                            pending_lines.clear();
                        } else {
                            for (uid, id) in &removed {
                                let _ = writeln!(pending_lines, "- {uid} :{id}");
                            }
                        }
                        mark_dirty = true;
                    }
                }
                FsyncMode::Always => {
                    if !*persisted {
                        return Ok(());
                    }
                    *tombstones += removed.len();
                    if *needs_rewrite || *tombstones >= TOMBSTONE_COMPACT_THRESHOLD {
                        *needs_rewrite = true;
                        pending_lines.clear();
                    } else {
                        for (uid, id) in &removed {
                            let _ = writeln!(pending_lines, "- {uid} :{id}");
                        }
                    }
                    flush_now = true;
                }
            }
        }

        if mark_dirty {
            self.mark_dirty_one(user, mailbox);
            return Ok(());
        }

        if flush_now {
            let slot_io = Arc::clone(&slot);
            tokio::task::spawn_blocking(move || flush_slot_blocking(&slot_io))
                .await
                .map_err(|e| ChatmailError::storage(format!("uidlist remove join: {e}")))??;
        }
        Ok(())
    }
}

fn flush_dirty_blocking(inner: &UidListStoreInner) {
    let inbox_users: Vec<String> = inner
        .dirty_inboxes
        .iter()
        .map(|e| e.key().clone())
        .collect();
    let folder_keys: Vec<(String, String)> = inner
        .dirty_folders
        .iter()
        .map(|e| e.key().clone())
        .collect();
    if inbox_users.is_empty() && folder_keys.is_empty() {
        return;
    }

    let mut slots: Vec<Arc<UidListSlot>> =
        Vec::with_capacity(inbox_users.len() + folder_keys.len());

    for user in inbox_users {
        // Remove BEFORE flushing so any concurrent mark_dirty re-queues cleanly.
        inner.dirty_inboxes.remove(user.as_str());
        if let Some(slot) = inner
            .inbox_entries
            .get(user.as_str())
            .map(|e| Arc::clone(e.value()))
        {
            slots.push(slot);
        }
    }
    for (user, mailbox) in folder_keys {
        inner.dirty_folders.remove(&(user.clone(), mailbox.clone()));
        if let Some(slot) = inner
            .folder_entries
            .get(&(user, mailbox))
            .map(|e| Arc::clone(e.value()))
        {
            slots.push(slot);
        }
    }

    if !slots.is_empty() {
        flush_slots_parallel(&slots);
    }
}

fn flush_slots_parallel(slots: &[Arc<UidListSlot>]) {
    if slots.len() >= PARALLEL_IO_THRESHOLD {
        let workers = PARALLEL_IO_THREADS.min(slots.len());
        let chunk_size = slots.len().div_ceil(workers);
        std::thread::scope(|s| {
            for chunk in slots.chunks(chunk_size) {
                s.spawn(move || {
                    for slot in chunk {
                        let _ = flush_slot_blocking(slot);
                    }
                });
            }
        });
    } else {
        for slot in slots {
            let _ = flush_slot_blocking(slot);
        }
    }
}

fn serialize_uidlist(data: &UidListData) -> String {
    let mut buf = String::with_capacity(24 + data.records.len() * 48);
    let _ = writeln!(
        buf,
        "{} V{} N{}",
        UIDLIST_VERSION, data.uid_validity, data.next_uid
    );
    let mut by_id: Vec<(&String, &UidRecord)> = data.records.iter().collect();
    by_id.sort_by_key(|(_, r)| r.uid);
    for (base_id, r) in by_id {
        let _ = writeln!(
            buf,
            "{} S{} T{} :{}",
            r.uid, r.size, r.internal_secs, base_id
        );
    }
    buf
}

fn flush_slot_blocking(slot: &UidListSlot) -> Result<()> {
    let _io = slot.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    enum Op {
        None,
        Append {
            path: PathBuf,
            tmp_dir: PathBuf,
            lines: String,
        },
        Rewrite {
            path: PathBuf,
            tmp_dir: PathBuf,
            content: String,
        },
    }

    let op = {
        let mut g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
        let (Some(path), Some(tmp_dir), Some(data)) =
            (g.uidlist_path.clone(), g.tmp_dir.clone(), g.data.as_ref())
        else {
            return Ok(());
        };
        if g.needs_rewrite {
            let content = serialize_uidlist(data);
            g.persisted = true;
            g.tombstones = 0;
            g.pending_lines.clear();
            g.needs_rewrite = false;
            Op::Rewrite {
                path,
                tmp_dir,
                content,
            }
        } else if !g.pending_lines.is_empty() {
            let lines = std::mem::take(&mut g.pending_lines);
            Op::Append {
                path,
                tmp_dir,
                lines,
            }
        } else {
            Op::None
        }
    };

    match op {
        Op::None => Ok(()),
        Op::Rewrite {
            path,
            tmp_dir,
            content,
        } => write_uidlist_blocking(&path, &tmp_dir, &content),
        Op::Append {
            path,
            tmp_dir,
            lines,
        } => match std::fs::OpenOptions::new().append(true).open(&path) {
            Ok(mut f) => {
                f.write_all(lines.as_bytes())?;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Rare fallback: file vanished externally — serialize from live memory now.
                let fallback = {
                    let mut g = slot.entry.lock().unwrap_or_else(|e| e.into_inner());
                    let content = g.data.as_ref().map(serialize_uidlist);
                    if content.is_some() {
                        g.persisted = true;
                        g.tombstones = 0;
                        g.pending_lines.clear();
                        g.needs_rewrite = false;
                    }
                    content
                };
                if let Some(content) = fallback {
                    write_uidlist_blocking(&path, &tmp_dir, &content)
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(ChatmailError::from(e)),
        },
    }
}

fn write_uidlist_blocking(path: &Path, tmp_dir: &Path, content: &str) -> Result<()> {
    let seq = UIDLIST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = tmp_dir.join(format!(".chatmail-uidlist.{seq}.tmp"));
    if let Err(e) = std::fs::write(&tmp, content.as_bytes()) {
        if e.kind() == std::io::ErrorKind::NotFound {
            std::fs::create_dir_all(tmp_dir)?;
            std::fs::write(&tmp, content.as_bytes())?;
        } else {
            return Err(ChatmailError::from(e));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(ChatmailError::from(e));
    }
    Ok(())
}

fn read_uidlist_blocking(path: &Path) -> Result<UidListData> {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(UidListData::default()),
        Err(e) => return Err(ChatmailError::from(e)),
    };
    Ok(parse_uidlist(&content))
}

fn parse_uidlist(content: &str) -> UidListData {
    let mut data = UidListData::default();
    let mut max_seen_uid = 0u32;
    let mut lines = content.lines();
    if let Some(header) = lines.next() {
        for tok in header.split_whitespace() {
            if let Some(v) = tok.strip_prefix('V') {
                if let Ok(n) = v.parse() {
                    data.uid_validity = n;
                }
            } else if let Some(n) = tok.strip_prefix('N') {
                if let Ok(n) = n.parse() {
                    data.next_uid = n;
                }
            }
        }
    }
    for line in lines {
        // Tombstone line: `- <uid> :<base_id>`
        if let Some(rest) = line.strip_prefix("- ") {
            if let Some((uid_str, base_id)) = rest.split_once(" :") {
                if let Ok(uid) = uid_str.trim().parse::<u32>() {
                    max_seen_uid = max_seen_uid.max(uid);
                }
                data.records.remove(base_id);
            }
            continue;
        }
        // `<uid> S<size> T<secs> :<base_id>` — `:` separator keeps base ids with spaces intact.
        let Some((meta, base_id)) = line.split_once(" :") else {
            continue;
        };
        let mut parts = meta.split_whitespace();
        let Some(uid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        max_seen_uid = max_seen_uid.max(uid);
        let mut size = 0u64;
        let mut internal_secs = 0u64;
        for tok in parts {
            if let Some(s) = tok.strip_prefix('S') {
                size = s.parse().unwrap_or(0);
            } else if let Some(t) = tok.strip_prefix('T') {
                internal_secs = t.parse().unwrap_or(0);
            }
        }
        data.records.insert(
            base_id.to_string(),
            UidRecord {
                uid,
                size,
                internal_secs,
            },
        );
    }
    // Guard against a corrupt/empty header or tombstoned tail handing out a UID <= any prior UID.
    let max_live = data.records.values().map(|r| r.uid).max().unwrap_or(0);
    let max_uid = max_seen_uid.max(max_live);
    if data.next_uid <= max_uid {
        data.next_uid = max_uid + 1;
    }
    if data.uid_validity == 0 {
        data.uid_validity = UID_VALIDITY;
    }
    data
}

#[cfg(test)]
async fn read_uidlist(path: &Path) -> Result<UidListData> {
    let p = path.to_path_buf();
    tokio::task::spawn_blocking(move || read_uidlist_blocking(&p))
        .await
        .map_err(|e| ChatmailError::storage(format!("uidlist read join: {e}")))?
}

#[cfg(test)]
async fn write_uidlist(path: &Path, tmp_dir: &Path, data: &UidListData) -> Result<()> {
    let content = serialize_uidlist(data);
    let p = path.to_path_buf();
    let t = tmp_dir.to_path_buf();
    tokio::task::spawn_blocking(move || write_uidlist_blocking(&p, &t, &content))
        .await
        .map_err(|e| ChatmailError::storage(format!("uidlist write join: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maildir::MailboxStore;
    use tokio::fs;

    async fn touch(dir: &Path, name: &str) {
        fs::create_dir_all(dir).await.unwrap();
        fs::write(dir.join(name), b"body").await.unwrap();
    }

    /// P11-UT26: first sync assigns sequential UIDs and persists the index file.
    #[tokio::test]
    async fn p11_ut26_sync_assigns_and_persists_uids() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_mailbox_dir("u@test", "INBOX").await.unwrap();
        touch(&paths.new, "aaa").await;
        touch(&paths.new, "bbb").await;

        let uidlist = UidListStore::default();
        let msgs = uidlist.sync("u@test", "INBOX", &paths).await.unwrap().0;
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].uid, 1);
        assert_eq!(msgs[1].uid, 2);
        assert!(paths.root.join(UIDLIST_FILE).exists());
    }

    /// P11-UT27: UIDs are stable across deletion — survivors keep their UID, no renumber.
    #[tokio::test]
    async fn p11_ut27_uids_stable_after_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_mailbox_dir("u@test", "INBOX").await.unwrap();
        touch(&paths.new, "aaa").await;
        touch(&paths.new, "bbb").await;
        touch(&paths.new, "ccc").await;

        let uidlist = UidListStore::default();
        let first = uidlist.sync("u@test", "INBOX", &paths).await.unwrap().0;
        assert_eq!(
            first.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );

        // Delete the middle message; its UID (2) must not be reused.
        fs::remove_file(paths.new.join("bbb")).await.unwrap();
        let after = uidlist.sync("u@test", "INBOX", &paths).await.unwrap().0;
        assert_eq!(after.iter().map(|m| m.uid).collect::<Vec<_>>(), vec![1, 3]);

        // A new message gets UID 4, never the freed 2.
        touch(&paths.new, "ddd").await;
        let grown = uidlist.sync("u@test", "INBOX", &paths).await.unwrap().0;
        assert_eq!(
            grown.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![1, 3, 4]
        );
    }

    /// P11-UT28: a cold store (restart) reloads the persisted UIDs instead of renumbering.
    #[tokio::test]
    async fn p11_ut28_uids_persist_across_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_mailbox_dir("u@test", "INBOX").await.unwrap();
        touch(&paths.new, "aaa").await;
        touch(&paths.new, "bbb").await;

        let first = UidListStore::default()
            .sync("u@test", "INBOX", &paths)
            .await
            .unwrap()
            .0;
        let aaa_uid = first.iter().find(|m| m.base_id == "aaa").unwrap().uid;

        // Fresh store instance == process restart with a cold in-memory cache.
        let reloaded = UidListStore::default()
            .sync("u@test", "INBOX", &paths)
            .await
            .unwrap()
            .0;
        assert_eq!(
            reloaded.iter().find(|m| m.base_id == "aaa").unwrap().uid,
            aaa_uid
        );
        assert_eq!(reloaded.len(), 2);
    }

    /// P11-UT29: a flag-change rename (new/ -> cur/) preserves the UID.
    #[tokio::test]
    async fn p11_ut29_uid_survives_flag_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_mailbox_dir("u@test", "INBOX").await.unwrap();
        touch(&paths.new, "msg1").await;

        let uidlist = UidListStore::default();
        let before = uidlist.sync("u@test", "INBOX", &paths).await.unwrap().0;
        let uid = before[0].uid;

        // A flag rename changes the filename, but not its stable base id.
        let name = crate::maildir_message::maildir_filename(
            "msg1",
            &MaildirFlags {
                seen: true,
                deleted: false,
            },
        );
        fs::rename(paths.new.join("msg1"), paths.cur.join(name))
            .await
            .unwrap();
        let after = uidlist.sync("u@test", "INBOX", &paths).await.unwrap().0;
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].uid, uid);
        assert!(after[0].flags.seen);
    }

    /// P11-UT30: index round-trips through the text format (parse what we wrote).
    #[tokio::test]
    async fn p11_ut30_uidlist_file_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let tmp_dir = root.join("tmp");
        let path = root.join(UIDLIST_FILE);

        let mut data = UidListData {
            next_uid: 5,
            ..UidListData::default()
        };
        data.records.insert(
            "id-a".into(),
            UidRecord {
                uid: 1,
                size: 100,
                internal_secs: 1_700_000_000,
            },
        );
        data.records.insert(
            "id-b".into(),
            UidRecord {
                uid: 4,
                size: 200,
                internal_secs: 1_700_000_100,
            },
        );
        write_uidlist(&path, &tmp_dir, &data).await.unwrap();

        let parsed = read_uidlist(&path).await.unwrap();
        assert_eq!(parsed.uid_validity, UID_VALIDITY);
        assert_eq!(parsed.next_uid, 5);
        assert_eq!(parsed.records.get("id-a").unwrap().uid, 1);
        assert_eq!(parsed.records.get("id-a").unwrap().size, 100);
        assert_eq!(parsed.records.get("id-b").unwrap().uid, 4);
        assert_eq!(
            parsed.records.get("id-b").unwrap().internal_secs,
            1_700_000_100
        );
    }

    /// Issue #233: deleting every message, or only the highest UID, must not rewind next_uid.
    #[tokio::test]
    async fn uid_next_does_not_rewind_after_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_mailbox_dir("u@test", "INBOX").await.unwrap();
        touch(&paths.new, "aaa").await;
        touch(&paths.new, "bbb").await;
        touch(&paths.new, "ccc").await;

        let uidlist = UidListStore::default();
        let (first, next) = uidlist.sync("u@test", "INBOX", &paths).await.unwrap();
        assert_eq!(
            first.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(next, 4);

        fs::remove_file(paths.new.join("ccc")).await.unwrap();
        let (after_highest, next) = uidlist.sync("u@test", "INBOX", &paths).await.unwrap();
        assert_eq!(
            after_highest.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(next, 4);

        fs::remove_file(paths.new.join("aaa")).await.unwrap();
        fs::remove_file(paths.new.join("bbb")).await.unwrap();
        let (empty, next) = uidlist.sync("u@test", "INBOX", &paths).await.unwrap();
        assert!(empty.is_empty());
        assert_eq!(next, 4);
    }

    /// P11-UT31: a missing index file is treated as an empty mailbox, not an error.
    #[tokio::test]
    async fn p11_ut31_missing_index_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let data = read_uidlist(&tmp.path().join("does-not-exist"))
            .await
            .unwrap();
        assert_eq!(data.next_uid, 1);
        assert!(data.records.is_empty());
    }

    /// Regression: append-only `pre_register` and single-pass `remove_batch` preserve
    /// monotonic UIDs and UIDNEXT across cold restarts.
    #[tokio::test]
    async fn uidlist_append_pre_register_and_remove_batch_survive_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_mailbox_dir("u@test", "INBOX").await.unwrap();
        let uidlist = UidListStore::default();

        let ids: Vec<String> = (1..=50).map(|i| format!("msg-{i:03}")).collect();
        for (idx, id) in ids.iter().enumerate() {
            touch(&paths.new, id).await;
            let uid = uidlist
                .pre_register(
                    "u@test",
                    "INBOX",
                    &paths,
                    id,
                    4,
                    1_700_000_000,
                    FsyncMode::Optimized,
                )
                .await
                .unwrap();
            assert_eq!(uid, (idx + 1) as u32);
        }

        // Cold read from disk must recover all 50 appended UIDs and next_uid == 51
        let cold = UidListStore::default();
        let (reloaded, next_uid) = cold.sync("u@test", "INBOX", &paths).await.unwrap();
        assert_eq!(reloaded.len(), 50);
        assert_eq!(next_uid, 51);
        assert_eq!(reloaded.last().unwrap().uid, 50);

        // Batch-remove all 50 files + compact uidlist once
        for id in &ids {
            fs::remove_file(paths.new.join(id)).await.unwrap();
        }
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        uidlist
            .remove_batch("u@test", "INBOX", &paths, &refs)
            .await
            .unwrap();

        // Cold read after full compaction must see 0 messages and UIDNEXT still 51
        let after = read_uidlist(&paths.root.join(UIDLIST_FILE)).await.unwrap();
        assert!(after.records.is_empty());
        assert_eq!(after.next_uid, 51);
    }

    /// Regression: delete tombstones below the compaction threshold preserve monotonic UIDNEXT
    /// across a cold restart without requiring a full tmp+rename rewrite on every delete.
    #[tokio::test]
    async fn uidlist_delete_tombstones_survive_cold_restart_below_compaction_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_mailbox_dir("u@test", "INBOX").await.unwrap();
        let uidlist = UidListStore::default();

        for i in 1..=5 {
            let id = format!("tomb-{i}");
            touch(&paths.new, &id).await;
            uidlist
                .pre_register(
                    "u@test",
                    "INBOX",
                    &paths,
                    &id,
                    4,
                    1_700_000_000,
                    FsyncMode::Optimized,
                )
                .await
                .unwrap();
        }
        // Delete all 5 (below TOMBSTONE_COMPACT_THRESHOLD=32 -> writes append-only `- <uid> :<id>` tombstones)
        for i in 1..=5 {
            let id = format!("tomb-{i}");
            fs::remove_file(paths.new.join(&id)).await.unwrap();
            uidlist
                .remove_batch("u@test", "INBOX", &paths, &[id.as_str()])
                .await
                .unwrap();
        }
        let raw = fs::read_to_string(paths.root.join(UIDLIST_FILE))
            .await
            .unwrap();
        assert!(
            raw.contains("- 5 :tomb-5"),
            "expected tombstone line: {raw}"
        );

        let cold = read_uidlist(&paths.root.join(UIDLIST_FILE)).await.unwrap();
        assert!(cold.records.is_empty());
        assert_eq!(
            cold.next_uid, 6,
            "cold restart must keep next_uid strictly above tombstoned max UID"
        );
    }

    /// Concurrency stress: overlapping `pre_register_batch_with_publish`, `sync`, and
    /// `flush_all_blocking` must never collide on `.chatmail-uidlist.*.tmp` rename paths or
    /// lose monotonic UIDs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn uidlist_concurrent_sync_pre_register_and_flush_never_collide() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = Arc::new(store.init_mailbox_dir("u@test", "INBOX").await.unwrap());
        let uidlist = Arc::new(UidListStore::default());

        // Seed 5 initial files so sync() has real work from the start.
        for i in 0..5 {
            touch(&paths.new, &format!("seed-{i}")).await;
        }
        let _ = uidlist.sync("u@test", "INBOX", &paths).await.unwrap();

        let mut handles = Vec::new();
        for worker in 0..4usize {
            let ul = Arc::clone(&uidlist);
            let p = Arc::clone(&paths);
            handles.push(tokio::spawn(async move {
                for seq in 0..25usize {
                    let id = format!("w{worker}-m{seq}");
                    touch(&p.new, &id).await;
                    let items = [("u@test", p.as_ref(), id.as_str(), 128u64, 1_700_000_000u64)];
                    let mut assigned = None;
                    ul.pre_register_batch_with_publish(
                        "INBOX",
                        &items,
                        FsyncMode::Optimized,
                        |_idx, res| {
                            assigned = res;
                        },
                    )
                    .await;
                    assert!(assigned.is_some(), "pre_register must assign a UID");
                    if seq % 5 == 0 {
                        let _ = ul.sync("u@test", "INBOX", &p).await.unwrap();
                    }
                    if seq % 7 == 0 {
                        let ul_flush = Arc::clone(&ul);
                        tokio::task::spawn_blocking(move || ul_flush.flush_all_blocking())
                            .await
                            .unwrap();
                    }
                }
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        let ul_flush = Arc::clone(&uidlist);
        tokio::task::spawn_blocking(move || ul_flush.flush_all_blocking())
            .await
            .unwrap();

        // Cold restart must observe all 105 messages with strictly unique monotonic UIDs 1..=105.
        let cold = UidListStore::default();
        let (reloaded, next_uid) = cold.sync("u@test", "INBOX", &paths).await.unwrap();
        assert_eq!(reloaded.len(), 105);
        assert_eq!(next_uid, 106);
        for (i, msg) in reloaded.iter().enumerate() {
            assert_eq!(msg.uid, (i + 1) as u32);
        }
    }
}
