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
//!   `stat` files we have never seen before — known messages reuse the cached metadata. This is the
//!   syscall win Dovecot gets from its uidlist.
//! * The in-memory [`crate::maildir_cache::MaildirListCache`] sits in front of this so an unchanged
//!   mailbox skips the `readdir` entirely; the uidlist only runs when the directory mtime changed
//!   (a write) or after a restart (cold cache).

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use chatmail_types::{ChatmailError, Result};
use dashmap::DashMap;
use tokio::fs;
use tokio::sync::Mutex;

use crate::maildir::MaildirPaths;
use crate::maildir_message::{split_maildir_filename, MaildirFlags, StoredMessage};
use crate::storage_policy::FsyncMode;

/// Index filename at the maildir root (alongside `new/`, `cur/`, `tmp/`).
const UIDLIST_FILE: &str = "chatmail-uidlist";
/// Atomic-write staging name inside `tmp/` (per-mailbox lock makes a fixed name safe).
const UIDLIST_TMP: &str = ".chatmail-uidlist.tmp";
/// File format version (header first token).
const UIDLIST_VERSION: u32 = 1;
/// Constant UIDVALIDITY: UIDs are globally stable, so validity never needs to change.
const UID_VALIDITY: u32 = 1;
/// Compact the append-only uidlist after this many delete tombstones accumulate.
const TOMBSTONE_COMPACT_THRESHOLD: usize = 32;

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
    persisted: bool,
    tombstones: usize,
}

enum UidWriteOp {
    Append {
        path: PathBuf,
        tmp_dir: PathBuf,
        line: String,
        fallback_full: String,
    },
    Rewrite {
        path: PathBuf,
        tmp_dir: PathBuf,
        content: String,
    },
}

/// Serializes uidlist read-modify-write per mailbox with an in-memory cache + O(1) append path.
#[derive(Debug, Default)]
pub struct UidListStore {
    entries: DashMap<(String, String), Arc<Mutex<UidListEntry>>>,
}

impl UidListStore {
    fn entry_for(&self, user: &str, mailbox: &str) -> Arc<Mutex<UidListEntry>> {
        self.entries
            .entry((user.to_string(), mailbox.to_string()))
            .or_insert_with(|| Arc::new(Mutex::new(UidListEntry::default())))
            .clone()
    }

    /// Reconcile the persisted index with the maildir and return the listing with stable UIDs
    /// plus the next UID to assign.
    pub(crate) async fn sync(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
    ) -> Result<(Vec<StoredMessage>, u32)> {
        let lock = self.entry_for(user, mailbox);
        let mut entry = lock.lock().await;

        let uidlist_path = paths.root.join(UIDLIST_FILE);
        let UidListEntry {
            data: slot,
            persisted,
            tombstones,
        } = &mut *entry;
        if slot.is_none() {
            let exists = uidlist_path.exists();
            *slot = Some(read_uidlist(&uidlist_path).await?);
            *persisted = exists;
            *tombstones = 0;
        }
        let data = slot.as_mut().expect("uidlist initialized");

        let mut present: Vec<PresentFile> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        for (in_cur, dir) in [(false, &paths.new), (true, &paths.cur)] {
            if !dir.exists() {
                continue;
            }
            let mut rd = fs::read_dir(dir).await?;
            while let Some(ent) = rd.next_entry().await? {
                if !ent.file_type().await?.is_file() {
                    continue;
                }
                let filename = ent.file_name().to_string_lossy().into_owned();
                let (base_ref, mut flags) = split_maildir_filename(&filename);
                if in_cur && !flags.seen {
                    flags.seen = true;
                }
                let base_id = base_ref.to_string();
                seen_ids.insert(base_id.clone());

                // Dovecot's win: only stat files we have never indexed. Known files reuse the
                // cached size/internal_date (content is immutable; flag changes only rename).
                let (size, internal_secs, is_new) = match data.records.get(&base_id) {
                    Some(rec) => (rec.size, rec.internal_secs, false),
                    None => {
                        let meta = ent.metadata().await?;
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

        let mut dirty = false;

        // Expunged files: drop their records but never lower next_uid (no UID reuse).
        let before = data.records.len();
        data.records.retain(|id, _| seen_ids.contains(id));
        if data.records.len() != before {
            dirty = true;
        }

        // Assign UIDs to newly discovered files in arrival order (internal date, then base id for
        // determinism) so sequence numbers match delivery order.
        let mut new_files: Vec<&PresentFile> = present.iter().filter(|p| p.is_new).collect();
        new_files.sort_by(|a, b| {
            a.internal_secs
                .cmp(&b.internal_secs)
                .then_with(|| a.base_id.cmp(&b.base_id))
        });
        for p in new_files {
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

        if dirty {
            write_uidlist(&uidlist_path, &paths.tmp, data).await?;
            *persisted = true;
            *tombstones = 0;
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
        Ok((out, next_uid))
    }

    /// The mailbox UIDVALIDITY (constant for chatmail; UIDs are globally stable).
    pub fn uid_validity(&self) -> u32 {
        UID_VALIDITY
    }

    /// Dovecot-style eager registration at commit time.
    ///
    /// Called by the message commit path (right after the file is placed in new/)
    /// to allocate a stable UID and write the uidlist record *immediately*,
    /// instead of waiting for the next listing's readdir to discover the file.
    /// This matches the spirit of maildir_uidlist_sync_next_uid + partial update
    /// in Dovecot: the saver tells the index about the new message at save time.
    ///
    /// Under FsyncMode::Never we relax even this: we only bump next_uid in memory
    /// (protected by the per-mailbox lock for basic atomicity). We skip the
    /// disk write of the uidlist file entirely. This is safe for the "maximum
    /// throughput, no durability" case and removes per-APPEND metadata cost
    /// that Dovecot also removes when mail_fsync=never.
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
        let lock = self.entry_for(user, mailbox);
        let mut entry = lock.lock().await;

        let uidlist_path = paths.root.join(UIDLIST_FILE);
        let UidListEntry {
            data: slot,
            persisted,
            tombstones,
        } = &mut *entry;
        if slot.is_none() {
            let exists = uidlist_path.exists();
            *slot = Some(read_uidlist(&uidlist_path).await?);
            *persisted = exists;
            *tombstones = 0;
        }
        let data = slot.as_mut().expect("uidlist initialized");

        if let Some(rec) = data.records.get(base_id) {
            return Ok((rec.uid, data.next_uid));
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

        if fsync_mode == FsyncMode::Never {
            return Ok((uid, next_uid));
        }

        // O(1) append-only persistence in one blocking hop (avoids O(N^2) rewrite & 3 tokio::fs hops).
        let op = if *persisted {
            UidWriteOp::Append {
                path: uidlist_path,
                tmp_dir: paths.tmp.clone(),
                line: format!("{uid} S{size} T{internal_secs} :{base_id}\n"),
                fallback_full: serialize_uidlist(data),
            }
        } else {
            *persisted = true;
            *tombstones = 0;
            UidWriteOp::Rewrite {
                path: uidlist_path,
                tmp_dir: paths.tmp.clone(),
                content: serialize_uidlist(data),
            }
        };
        tokio::task::spawn_blocking(move || apply_uid_write_op(&op))
            .await
            .map_err(|e| ChatmailError::storage(format!("uidlist write join: {e}")))??;
        Ok((uid, next_uid))
    }

    /// Batch-register `K` multi-recipient deliveries and flush all uidlist updates in ONE
    /// `spawn_blocking` call (eliminating `3*K` tokio::fs thread-pool round-trips on large groups).
    pub(crate) async fn pre_register_batch(
        &self,
        mailbox: &str,
        items: &[(String, MaildirPaths, String, u64, u64)],
        fsync_mode: FsyncMode,
    ) -> Vec<Option<(u32, u32)>> {
        if items.is_empty() {
            return Vec::new();
        }
        let mut results: Vec<Option<(u32, u32)>> = vec![None; items.len()];
        let mut ops: Vec<UidWriteOp> = Vec::with_capacity(items.len());

        for (idx, (user, paths, base_id, size, internal_secs)) in items.iter().enumerate() {
            let lock = self.entry_for(user, mailbox);
            let mut entry = lock.lock().await;
            let uidlist_path = paths.root.join(UIDLIST_FILE);
            let UidListEntry {
                data: slot,
                persisted,
                tombstones,
            } = &mut *entry;
            if slot.is_none() {
                let exists = uidlist_path.exists();
                match read_uidlist(&uidlist_path).await {
                    Ok(loaded) => {
                        *slot = Some(loaded);
                        *persisted = exists;
                        *tombstones = 0;
                    }
                    Err(_) => continue,
                }
            }
            let data = slot.as_mut().expect("uidlist initialized");
            if let Some(rec) = data.records.get(base_id) {
                results[idx] = Some((rec.uid, data.next_uid));
                continue;
            }
            let uid = data.next_uid;
            data.next_uid = data.next_uid.saturating_add(1);
            let next_uid = data.next_uid;
            data.records.insert(
                base_id.clone(),
                UidRecord {
                    uid,
                    size: *size,
                    internal_secs: *internal_secs,
                },
            );
            results[idx] = Some((uid, next_uid));
            if fsync_mode == FsyncMode::Never {
                continue;
            }
            if *persisted {
                ops.push(UidWriteOp::Append {
                    path: uidlist_path,
                    tmp_dir: paths.tmp.clone(),
                    line: format!("{uid} S{size} T{internal_secs} :{base_id}\n"),
                    fallback_full: serialize_uidlist(data),
                });
            } else {
                *persisted = true;
                *tombstones = 0;
                ops.push(UidWriteOp::Rewrite {
                    path: uidlist_path,
                    tmp_dir: paths.tmp.clone(),
                    content: serialize_uidlist(data),
                });
            }
        }

        if !ops.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for op in &ops {
                    let _ = apply_uid_write_op(op);
                }
            })
            .await;
        }
        results
    }

    /// Remove a batch of expunged base_ids from the in-memory index.
    /// Uses O(1) append-only delete tombstones (`- <uid> :<base_id>`) between compactions
    /// so steady-state IMAP `STORE \Deleted` avoids tmp-file creation and `rename()` overhead.
    pub(crate) async fn remove_batch(
        &self,
        user: &str,
        mailbox: &str,
        paths: &MaildirPaths,
        base_ids: &[&str],
    ) -> Result<()> {
        if base_ids.is_empty() {
            return Ok(());
        }
        let lock = self.entry_for(user, mailbox);
        let mut entry = lock.lock().await;
        let uidlist_path = paths.root.join(UIDLIST_FILE);
        let UidListEntry {
            data: slot,
            persisted,
            tombstones,
        } = &mut *entry;
        if slot.is_none() {
            let exists = uidlist_path.exists();
            if !exists {
                return Ok(());
            }
            *slot = Some(read_uidlist(&uidlist_path).await?);
            *persisted = true;
            *tombstones = 0;
        }
        let data = slot.as_mut().expect("uidlist initialized");
        let mut removed: Vec<(u32, String)> = Vec::new();
        for id in base_ids {
            if let Some(rec) = data.records.remove(*id) {
                removed.push((rec.uid, (*id).to_string()));
            }
        }
        if removed.is_empty() || !*persisted {
            return Ok(());
        }
        *tombstones += removed.len();
        let op = if *tombstones >= TOMBSTONE_COMPACT_THRESHOLD {
            *tombstones = 0;
            UidWriteOp::Rewrite {
                path: uidlist_path,
                tmp_dir: paths.tmp.clone(),
                content: serialize_uidlist(data),
            }
        } else {
            let mut lines = String::with_capacity(removed.len() * 48);
            for (uid, id) in &removed {
                lines.push_str(&format!("- {uid} :{id}\n"));
            }
            UidWriteOp::Append {
                path: uidlist_path,
                tmp_dir: paths.tmp.clone(),
                line: lines,
                fallback_full: serialize_uidlist(data),
            }
        };
        tokio::task::spawn_blocking(move || apply_uid_write_op(&op))
            .await
            .map_err(|e| ChatmailError::storage(format!("uidlist remove join: {e}")))??;
        Ok(())
    }
}

fn serialize_uidlist(data: &UidListData) -> String {
    let mut buf = format!(
        "{} V{} N{}\n",
        UIDLIST_VERSION, data.uid_validity, data.next_uid
    );
    let mut by_id: Vec<(&String, &UidRecord)> = data.records.iter().collect();
    by_id.sort_by_key(|(_, r)| r.uid);
    for (base_id, r) in by_id {
        buf.push_str(&format!(
            "{} S{} T{} :{}\n",
            r.uid, r.size, r.internal_secs, base_id
        ));
    }
    buf
}

fn apply_uid_write_op(op: &UidWriteOp) -> Result<()> {
    match op {
        UidWriteOp::Append {
            path,
            tmp_dir,
            line,
            fallback_full,
        } => match std::fs::OpenOptions::new().append(true).open(path) {
            Ok(mut f) => {
                f.write_all(line.as_bytes())?;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                write_uidlist_blocking(path, tmp_dir, fallback_full)
            }
            Err(e) => Err(ChatmailError::from(e)),
        },
        UidWriteOp::Rewrite {
            path,
            tmp_dir,
            content,
        } => write_uidlist_blocking(path, tmp_dir, content),
    }
}

fn write_uidlist_blocking(path: &Path, tmp_dir: &Path, content: &str) -> Result<()> {
    let _ = std::fs::create_dir_all(tmp_dir);
    let tmp = tmp_dir.join(UIDLIST_TMP);
    std::fs::write(&tmp, content.as_bytes())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

async fn read_uidlist(path: &Path) -> Result<UidListData> {
    let content = match fs::read_to_string(path).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(UidListData::default()),
        Err(e) => return Err(ChatmailError::from(e)),
    };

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
    Ok(data)
}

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
}
