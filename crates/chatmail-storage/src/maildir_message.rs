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

use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use chatmail_types::{ChatmailError, Result};
use tokio::fs;

use crate::maildir::MailboxStore;
use crate::maildir_cache::DirMtime;

/// Parsed maildir filename flags (`:2,XY`, or `!2,XY` on Windows).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MaildirFlags {
    pub seen: bool,
    pub deleted: bool,
}

impl MaildirFlags {
    pub fn from_maildir_suffix(suffix: &str) -> Self {
        Self {
            seen: suffix.contains('S'),
            deleted: suffix.contains('T'),
        }
    }

    pub fn to_maildir_suffix(&self) -> String {
        let mut s = String::new();
        if self.seen {
            s.push('S');
        }
        if self.deleted {
            s.push('T');
        }
        s
    }

    pub fn imap_flags(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.seen {
            out.push("\\Seen");
        }
        if self.deleted {
            out.push("\\Deleted");
        }
        out
    }
}

/// One message on disk (maildir `new/` or `cur/`).
#[derive(Debug, Clone)]
pub struct StoredMessage {
    /// Stable IMAP UID assigned by the persistent uidlist (never reused, monotonic per mailbox).
    pub uid: u32,
    pub base_id: String,
    pub filename: String,
    pub size: u64,
    pub internal_date: SystemTime,
    pub flags: MaildirFlags,
}

pub fn split_maildir_filename(name: &str) -> (&str, MaildirFlags) {
    // Read both forms so a Windows mailbox can also be opened on Unix.
    if let Some(pos) = name.find(":2,").or_else(|| name.find("!2,")) {
        let base = &name[..pos];
        let flags = MaildirFlags::from_maildir_suffix(&name[pos + 3..]);
        (base, flags)
    } else {
        (name, MaildirFlags::default())
    }
}

pub fn maildir_filename(base_id: &str, flags: &MaildirFlags) -> String {
    let suffix = flags.to_maildir_suffix();
    if suffix.is_empty() {
        base_id.to_string()
    } else {
        // ':' is reserved on Windows (including NTFS alternate data streams).
        let marker = if cfg!(windows) { "!2," } else { ":2," };
        format!("{base_id}{marker}{suffix}")
    }
}

/// Messages currently in a mailbox, plus the next UID that mailbox will assign.
///
/// `uid_next` comes from the persistent uidlist and is cached with the message vector.
/// Recomputing it as `last_uid + 1` (or `1` when the mailbox is empty) reuses UIDs after a
/// deletion and makes IMAP `UIDNEXT` decrease while `UIDVALIDITY` stays the same.
#[derive(Debug, Clone)]
pub struct MailboxListing {
    pub messages: Vec<StoredMessage>,
    pub uid_next: u32,
}

/// Compact threshold: fold `tail` into `base` once it grows this large so reads remain fast.
const TAIL_COMPACT_THRESHOLD: usize = 32;

/// Immutable two-tier mailbox snapshot (`base` prefix + small `tail` delta).
///
/// Appending a newly delivered message or deleting a recent message only mutates `tail`
/// (0..32 items), keeping `base` (100..10,000+ backlog messages) untouched with O(1)
/// `Arc::clone` instead of copying hundreds of pointers on every delivery and delete.
#[derive(Debug, Clone, Default)]
pub struct MailboxMessages {
    base: Arc<Vec<Arc<StoredMessage>>>,
    tail: Arc<Vec<Arc<StoredMessage>>>,
}

impl MailboxMessages {
    pub fn from_vec(messages: Vec<StoredMessage>) -> Self {
        Self {
            base: Arc::new(messages.into_iter().map(Arc::new).collect()),
            tail: Arc::new(Vec::new()),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.base.len() + self.tail.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.base.is_empty() && self.tail.is_empty()
    }

    #[inline]
    pub fn last(&self) -> Option<&StoredMessage> {
        self.tail
            .last()
            .or_else(|| self.base.last())
            .map(Arc::as_ref)
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<&StoredMessage> {
        let base_len = self.base.len();
        if idx < base_len {
            self.base.get(idx).map(Arc::as_ref)
        } else {
            self.tail.get(idx - base_len).map(Arc::as_ref)
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &StoredMessage> {
        self.base.iter().chain(self.tail.iter()).map(Arc::as_ref)
    }

    /// Binary search by ascending UID across `base` and `tail`, returning the first logical
    /// index where `msg.uid >= target_uid`.
    pub fn partition_point_uid(&self, target_uid: u32) -> usize {
        if self.base.last().is_some_and(|m| m.uid >= target_uid) {
            self.base.partition_point(|m| m.uid < target_uid)
        } else {
            self.base.len() + self.tail.partition_point(|m| m.uid < target_uid)
        }
    }

    /// O(1) append for strictly ascending UID (the steady-state delivery path); falls back to
    /// merging and sorting if an out-of-order UID arrives.
    pub(crate) fn push_ordered(&mut self, msg: StoredMessage) {
        if self.last().is_none_or(|last| last.uid < msg.uid) {
            let tail = Arc::make_mut(&mut self.tail);
            tail.push(Arc::new(msg));
            if tail.len() >= TAIL_COMPACT_THRESHOLD {
                self.compact_tail();
            }
            return;
        }
        if self.iter().any(|m| m.base_id == msg.base_id) {
            return;
        }
        self.compact_tail();
        let base = Arc::make_mut(&mut self.base);
        base.push(Arc::new(msg));
        base.sort_by_key(|m| m.uid);
    }

    /// Remove messages by `base_id`, checking `tail` first so deleting recent relay messages
    /// is O(1) and never clones or mutates `base`.
    pub(crate) fn remove_by_base_ids(&mut self, removed_base_ids: &[&str]) {
        if removed_base_ids.len() == 1 {
            let target = removed_base_ids[0];
            if let Some(pos) = self.tail.iter().rposition(|m| m.base_id == target) {
                Arc::make_mut(&mut self.tail).remove(pos);
                return;
            }
            if let Some(pos) = self.base.iter().rposition(|m| m.base_id == target) {
                Arc::make_mut(&mut self.base).remove(pos);
            }
            return;
        }
        let mut any_in_tail = false;
        let mut any_in_base = false;
        for &id in removed_base_ids {
            if self.tail.iter().any(|m| m.base_id == id) {
                any_in_tail = true;
            } else {
                any_in_base = true;
            }
        }
        if any_in_tail {
            Arc::make_mut(&mut self.tail)
                .retain(|m| !removed_base_ids.contains(&m.base_id.as_str()));
        }
        if any_in_base {
            Arc::make_mut(&mut self.base)
                .retain(|m| !removed_base_ids.contains(&m.base_id.as_str()));
        }
    }

    /// Remove messages by UID (fallback path in IMAP `STORE \Deleted`).
    pub fn retain_excluding_uids(&mut self, excluded_uids: &[u32]) {
        if self.tail.iter().any(|m| excluded_uids.contains(&m.uid)) {
            Arc::make_mut(&mut self.tail).retain(|m| !excluded_uids.contains(&m.uid));
        }
        if self.base.iter().any(|m| excluded_uids.contains(&m.uid)) {
            Arc::make_mut(&mut self.base).retain(|m| !excluded_uids.contains(&m.uid));
        }
    }

    fn compact_tail(&mut self) {
        if self.tail.is_empty() {
            return;
        }
        let base = Arc::make_mut(&mut self.base);
        base.extend(self.tail.iter().cloned());
        self.tail = Arc::new(Vec::new());
    }
}

impl std::ops::Index<usize> for MailboxMessages {
    type Output = StoredMessage;

    #[inline]
    fn index(&self, idx: usize) -> &Self::Output {
        self.get(idx).expect("MailboxMessages index out of bounds")
    }
}

/// Zero-clone shared view of a mailbox listing for hot IMAP paths (`IDLE`, `FETCH`, `SELECT`).
#[derive(Debug, Clone, Default)]
pub struct SharedMailboxListing {
    pub messages: MailboxMessages,
    pub uid_next: u32,
}

/// List messages in a mailbox as a shared [`SharedMailboxListing`], avoiding per-command
/// Vec and String clones on large mailboxes.
pub async fn list_mailbox_messages_shared(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
) -> Result<SharedMailboxListing> {
    let paths = store.maildir_paths_shared(user, mailbox);
    if let Some(cached) = store
        .list_cache()
        .get_if_fresh_shared(user, mailbox, &paths.new, &paths.cur)
        .await
    {
        return Ok(cached);
    }

    // Snapshot generation and directory mtimes *before* sync so a concurrent delivery's
    // invalidate/record_delivered discards any incomplete listing we might try to publish (#115).
    // Retry once if the mailbox mutated mid-scan, always snapshotting *before* the retry sync
    // and never caching a listing that raced with concurrent mutations.
    for attempt in 0..2 {
        let gen = store.list_cache().generation(user, mailbox);
        let (new_mtime, cur_mtime) =
            crate::maildir_cache::MaildirListCache::dir_mtime_pair(&paths.new, &paths.cur).await;
        let (messages, uid_next) = store.uidlist().sync(user, mailbox, &paths).await?;

        let (new_mtime_after, cur_mtime_after) =
            crate::maildir_cache::MaildirListCache::dir_mtime_pair(&paths.new, &paths.cur).await;
        let gen_after = store.list_cache().generation(user, mailbox);
        let shared = SharedMailboxListing {
            messages: MailboxMessages::from_vec(messages),
            uid_next,
        };
        if gen_after == gen && new_mtime_after == new_mtime && cur_mtime_after == cur_mtime {
            store.list_cache().store_shared(
                user,
                mailbox,
                gen,
                new_mtime,
                cur_mtime,
                shared.clone(),
            );
            return Ok(shared);
        }
        if attempt == 1 {
            return Ok(shared);
        }
    }
    unreachable!("loop returns on attempt 0 or 1")
}

/// List messages in a mailbox, ordered by stable UID (oldest first).
///
/// Backed by the persistent [`crate::uidlist`] index: an unchanged mailbox is served from the
/// in-memory [`crate::maildir_cache`] fast path (no `readdir`), and on a real change the uidlist
/// reconciles the directory while only statting never-before-seen files.
pub async fn list_mailbox_messages(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
) -> Result<MailboxListing> {
    let shared = list_mailbox_messages_shared(store, user, mailbox).await?;
    Ok(MailboxListing {
        messages: shared.messages.iter().cloned().collect(),
        uid_next: shared.uid_next,
    })
}

pub(crate) async fn locate_message(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
    base_id: &str,
) -> Result<(PathBuf, MaildirFlags, bool)> {
    let paths = store.maildir_for_mailbox(user, mailbox);
    for (in_cur, dir) in [(false, &paths.new), (true, &paths.cur)] {
        if !dir.exists() {
            continue;
        }
        let mut rd = fs::read_dir(dir).await?;
        while let Some(ent) = rd.next_entry().await? {
            if !ent.file_type().await?.is_file() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let (id, flags) = split_maildir_filename(&name);
            if id == base_id {
                return Ok((ent.path(), flags, in_cur));
            }
        }
    }
    Err(ChatmailError::storage(format!(
        "message {base_id} not found in {mailbox} for {user}"
    )))
}

/// Fast O(1) path for applying flags when the caller already holds the cached maildir filename.
/// Falls back to [`locate_message`] only if the file was renamed concurrently.
pub async fn store_add_flags_known(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
    base_id: &str,
    filename: &str,
    add_seen: bool,
    add_deleted: bool,
) -> Result<MaildirFlags> {
    let paths = store.maildir_for_mailbox(user, mailbox);
    for (in_cur, dir) in [(false, &paths.new), (true, &paths.cur)] {
        let path = dir.join(filename);
        let (_, mut flags) = split_maildir_filename(filename);
        if in_cur {
            flags.seen = true;
        }
        if add_seen {
            flags.seen = true;
        }
        if add_deleted {
            match fs::remove_file(&path).await {
                Ok(()) => {
                    flags.deleted = true;
                    store.body_cache().remove(user, base_id);
                    store.invalidate_mailbox_listing(user, mailbox);
                    return Ok(flags);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(ChatmailError::from(e)),
            }
        }
        if fs::metadata(&path).await.is_ok() {
            let new_name = maildir_filename(base_id, &flags);
            let target_dir = if flags.seen { &paths.cur } else { &paths.new };
            fs::create_dir_all(target_dir).await?;
            let target = target_dir.join(&new_name);
            if path != target {
                fs::rename(&path, &target).await?;
            }
            store.invalidate_mailbox_listing(user, mailbox);
            return Ok(flags);
        }
    }
    store_add_flags(store, user, mailbox, base_id, add_seen, add_deleted).await
}

/// Fast O(N) batch deletion for `UID STORE <range> +FLAGS (\Deleted)`: unlinks known files
/// without unnecessary `stat(cur)` or `spawn_blocking` hops on single-message deletes, evicts
/// shared body-cache entries in O(1), coalesces uidlist tombstones, and updates the listing
/// cache incrementally.
pub async fn delete_known_messages(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
    items: &[(String, String)], // (base_id, filename)
) -> Result<usize> {
    let refs: Vec<(&str, &str)> = items
        .iter()
        .map(|(id, f)| (id.as_str(), f.as_str()))
        .collect();
    let (deleted, _) = delete_known_messages_and_list(store, user, mailbox, &refs).await?;
    Ok(deleted)
}

/// Zero-allocation variant of [`delete_known_messages`] that accepts borrowed `(base_id, filename)`
/// slices and returns the incrementally updated [`SharedMailboxListing`] when the cache stayed
/// warm, letting IMAP `handle_store` skip cloning `self.messages`.
pub async fn delete_known_messages_and_list(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
    items: &[(&str, &str)], // (base_id, filename)
) -> Result<(usize, Option<SharedMailboxListing>)> {
    if items.is_empty() {
        return Ok((0, None));
    }
    let paths = store.maildir_paths_shared(user, mailbox);
    let snap = store.list_cache().begin_mutation(user, mailbox);
    let has_cached = snap.has_cached;
    let need_stat = has_cached && !snap.skip_stat;
    struct DeleteGuard<'a> {
        store: &'a MailboxStore,
        user: &'a str,
        mailbox: &'a str,
        snap: crate::maildir_cache::DeliveryCacheSnapshot,
        armed: bool,
    }
    impl Drop for DeleteGuard<'_> {
        fn drop(&mut self) {
            if self.armed {
                self.store
                    .list_cache()
                    .end_mutation(self.user, self.mailbox, self.snap);
            }
        }
    }
    let mut guard = DeleteGuard {
        store,
        user,
        mailbox,
        snap,
        armed: has_cached,
    };

    struct DeleteBatchOutcome {
        removed_indices: Vec<usize>,
        missed_indices: Vec<usize>,
        touched_cur: bool,
        prev_new: Option<DirMtime>,
        prev_cur: Option<DirMtime>,
        after_new: Option<DirMtime>,
        after_cur: Option<DirMtime>,
    }

    // Fast inline path for small hot-dcache deletes (1–8 messages: the 99.9% IMAP relay cycle)
    // avoids Tokio blocking-pool scheduling overhead and intermediate String clones.
    let DeleteBatchOutcome {
        mut removed_indices,
        missed_indices,
        mut touched_cur,
        prev_new,
        prev_cur,
        mut after_new,
        mut after_cur,
    } = if items.len() <= 8 {
        let prev_new = if need_stat {
            DirMtime::from_std_path(&paths.new)
        } else {
            None
        };
        let mut prev_cur = None;
        let mut touched_cur = false;
        let mut removed_indices = Vec::with_capacity(items.len());
        let mut missed_indices = Vec::new();
        for (idx, &(_, filename)) in items.iter().enumerate() {
            match std::fs::remove_file(paths.new.join(filename)) {
                Ok(()) => {
                    removed_indices.push(idx);
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ChatmailError::from(e)),
            }
            if need_stat && !touched_cur {
                prev_cur = DirMtime::from_std_path(&paths.cur);
            }
            match std::fs::remove_file(paths.cur.join(filename)) {
                Ok(()) => {
                    touched_cur = true;
                    removed_indices.push(idx);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    missed_indices.push(idx);
                }
                Err(e) => return Err(ChatmailError::from(e)),
            }
        }
        let after_new = if need_stat {
            DirMtime::from_std_path(&paths.new)
        } else {
            None
        };
        let after_cur = if need_stat && touched_cur {
            DirMtime::from_std_path(&paths.cur)
        } else {
            None
        };
        DeleteBatchOutcome {
            removed_indices,
            missed_indices,
            touched_cur,
            prev_new,
            prev_cur,
            after_new,
            after_cur,
        }
    } else {
        let paths_io = Arc::clone(&paths);
        let filenames: Vec<String> = items.iter().map(|(_, f)| (*f).to_string()).collect();
        tokio::task::spawn_blocking(move || -> Result<DeleteBatchOutcome> {
            let prev_new = if need_stat {
                DirMtime::from_std_path(&paths_io.new)
            } else {
                None
            };
            let mut prev_cur = None;
            let mut touched_cur = false;
            let mut removed_indices = Vec::with_capacity(filenames.len());
            let mut missed_indices = Vec::new();
            for (idx, filename) in filenames.iter().enumerate() {
                match std::fs::remove_file(paths_io.new.join(filename)) {
                    Ok(()) => {
                        removed_indices.push(idx);
                        continue;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(ChatmailError::from(e)),
                }
                if need_stat && !touched_cur {
                    prev_cur = DirMtime::from_std_path(&paths_io.cur);
                }
                match std::fs::remove_file(paths_io.cur.join(filename)) {
                    Ok(()) => {
                        touched_cur = true;
                        removed_indices.push(idx);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        missed_indices.push(idx);
                    }
                    Err(e) => return Err(ChatmailError::from(e)),
                }
            }
            let after_new = if need_stat {
                DirMtime::from_std_path(&paths_io.new)
            } else {
                None
            };
            let after_cur = if need_stat && touched_cur {
                DirMtime::from_std_path(&paths_io.cur)
            } else {
                None
            };
            Ok(DeleteBatchOutcome {
                removed_indices,
                missed_indices,
                touched_cur,
                prev_new,
                prev_cur,
                after_new,
                after_cur,
            })
        })
        .await
        .map_err(|e| ChatmailError::storage(format!("delete join: {e}")))??
    };

    // Fallback scan only for files concurrently renamed between new/ and cur/.
    if !missed_indices.is_empty() {
        for idx in missed_indices {
            let base_id = items[idx].0;
            if let Ok((p, _, in_cur)) = locate_message(store, user, mailbox, base_id).await {
                if fs::remove_file(&p).await.is_ok() {
                    if in_cur {
                        touched_cur = true;
                    }
                    removed_indices.push(idx);
                }
            }
        }
        if need_stat {
            (after_new, after_cur) =
                crate::maildir_cache::MaildirListCache::dir_mtime_pair(&paths.new, &paths.cur)
                    .await;
        }
    }

    let mut updated_listing = None;
    if !removed_indices.is_empty() {
        let removed_refs: Vec<&str> = removed_indices.iter().map(|&i| items[i].0).collect();
        store.body_cache().remove_many(user, &removed_refs);
        let _ = store
            .uidlist()
            .remove_batch_with_mode(
                user,
                mailbox,
                &paths,
                &removed_refs,
                store.policy().fsync_mode,
            )
            .await;
        if has_cached {
            guard.armed = false;
            updated_listing = store.list_cache().record_deleted_snap(
                user,
                mailbox,
                snap,
                touched_cur,
                prev_new,
                prev_cur,
                after_new,
                after_cur,
                &removed_refs,
            );
        } else {
            store.invalidate_mailbox_listing(user, mailbox);
        }
    }
    Ok((removed_indices.len(), updated_listing))
}

/// Apply `+FLAGS (\Seen)` / `+FLAGS (\Deleted)` (Delta Chat core paths).
///
/// Chatmail is a **relay**, not a classical mailbox: messages land in INBOX briefly,
/// core fetches them, then marks `\Deleted` (default `delete_server_after=1` on
/// XCHATMAIL). Deletion is immediate — no long-lived `:2,T` staging.
pub async fn store_add_flags(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
    base_id: &str,
    add_seen: bool,
    add_deleted: bool,
) -> Result<MaildirFlags> {
    let (path, mut flags, in_cur) = locate_message(store, user, mailbox, base_id).await?;
    if in_cur {
        flags.seen = true;
    }
    if add_seen {
        flags.seen = true;
    }
    if add_deleted {
        flags.deleted = true;
        fs::remove_file(&path).await?;
        store.body_cache().remove(user, base_id);
        store.invalidate_mailbox_listing(user, mailbox);
        return Ok(flags);
    }
    let paths = store.maildir_for_mailbox(user, mailbox);
    let new_name = maildir_filename(base_id, &flags);
    let target_dir = if flags.seen { &paths.cur } else { &paths.new };
    fs::create_dir_all(target_dir).await?;
    let target = target_dir.join(&new_name);
    if path != target {
        fs::rename(&path, &target).await?;
    } else if in_cur != flags.seen {
        let other = if flags.seen {
            paths.new.join(&new_name)
        } else {
            paths.cur.join(&new_name)
        };
        fs::rename(&path, &other).await?;
    }
    store.invalidate_mailbox_listing(user, mailbox);
    Ok(flags)
}

pub async fn move_message(
    store: &MailboxStore,
    user: &str,
    from_mailbox: &str,
    to_mailbox: &str,
    base_id: &str,
) -> Result<()> {
    store.init_mailbox_dir(user, to_mailbox).await?;
    let (path, flags, _) = locate_message(store, user, from_mailbox, base_id).await?;
    let to_paths = store.maildir_for_mailbox(user, to_mailbox);
    let name = maildir_filename(base_id, &flags);
    let target_dir = if flags.seen {
        &to_paths.cur
    } else {
        &to_paths.new
    };
    fs::create_dir_all(target_dir).await?;
    fs::rename(&path, target_dir.join(&name)).await?;
    store.fsync().commit_directory(target_dir).await?;
    store.invalidate_mailbox_listing(user, from_mailbox);
    store.invalidate_mailbox_listing(user, to_mailbox);
    Ok(())
}

pub async fn copy_message(
    store: &MailboxStore,
    user: &str,
    from_mailbox: &str,
    to_mailbox: &str,
    base_id: &str,
) -> Result<String> {
    store.init_mailbox_dir(user, to_mailbox).await?;
    let body = super::read_blob(store, user, from_mailbox, base_id).await?;
    let new_id = uuid::Uuid::new_v4().to_string();
    write_message(
        store,
        user,
        to_mailbox,
        &new_id,
        &body,
        MaildirFlags::default(),
    )
    .await?;
    Ok(new_id)
}

async fn write_message(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
    base_id: &str,
    body: &[u8],
    flags: MaildirFlags,
) -> Result<PathBuf> {
    let paths = store.init_mailbox_dir(user, mailbox).await?;
    let name = maildir_filename(base_id, &flags);
    let tmp_path = paths.tmp.join(&name);
    let target_dir = if flags.seen { &paths.cur } else { &paths.new };
    let final_path = target_dir.join(&name);

    let mut file = fs::File::create(&tmp_path).await?;
    tokio::io::AsyncWriteExt::write_all(&mut file, body).await?;
    store.fsync().sync_file_data(&mut file).await?;
    fs::rename(&tmp_path, &final_path).await?;
    store.fsync().commit_directory(target_dir).await?;
    store.invalidate_mailbox_listing(user, mailbox);
    Ok(final_path)
}

/// Remove messages marked `\Deleted` (maildir `:2,T`).
pub async fn expunge_deleted(store: &MailboxStore, user: &str, mailbox: &str) -> Result<usize> {
    let paths = store.maildir_for_mailbox(user, mailbox);
    let mut removed = 0usize;
    for dir in [&paths.new, &paths.cur] {
        if !dir.exists() {
            continue;
        }
        let mut rd = fs::read_dir(dir).await?;
        while let Some(ent) = rd.next_entry().await? {
            if !ent.file_type().await?.is_file() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let (_, flags) = split_maildir_filename(&name);
            if flags.deleted {
                fs::remove_file(ent.path()).await?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write_blob;

    #[test]
    fn maildir_flag_roundtrip() {
        let flags = MaildirFlags {
            seen: true,
            deleted: true,
        };
        let name = maildir_filename("abc", &flags);
        if cfg!(windows) {
            assert_eq!(name, "abc!2,ST");
        } else {
            assert_eq!(name, "abc:2,ST");
        }
        let (base, parsed) = split_maildir_filename(&name);
        assert_eq!(base, "abc");
        assert_eq!(parsed, flags);
    }

    #[test]
    fn reads_windows_and_unix_maildir_flags() {
        for marker in [":2,", "!2,"] {
            for (suffix, seen, deleted) in [
                ("", false, false),
                ("S", true, false),
                ("T", false, true),
                ("ST", true, true),
            ] {
                let name = format!("message-id{marker}{suffix}");
                let (base, flags) = split_maildir_filename(&name);
                assert_eq!(base, "message-id");
                assert_eq!(flags, MaildirFlags { seen, deleted });
            }
        }
        assert_eq!(
            split_maildir_filename("message-id"),
            ("message-id", MaildirFlags::default())
        );
    }

    #[tokio::test]
    async fn imported_flag_names_preserve_uid_and_body() {
        for marker in ["!2,", ":2,"] {
            if cfg!(windows) && marker == ":2," {
                continue; // Windows cannot create a colon filename, even as a fixture.
            }
            let tmp = tempfile::tempdir().unwrap();
            let store = MailboxStore::new(tmp.path());
            let user = "u@test";
            write_blob(&store, user, "imported", b"original body")
                .await
                .unwrap();
            let before = list_mailbox_messages(&store, user, "INBOX").await.unwrap();
            let paths = store.maildir_for_user(user);
            fs::rename(
                paths.new.join("imported"),
                paths.cur.join(format!("imported{marker}S")),
            )
            .await
            .unwrap();
            drop(store);
            let store = MailboxStore::new(tmp.path());
            let after = list_mailbox_messages(&store, user, "INBOX").await.unwrap();
            assert_eq!(after.messages.len(), 1);
            assert_eq!(after.messages[0].base_id, "imported");
            assert_eq!(after.messages[0].uid, before.messages[0].uid);
            assert_eq!(after.uid_next, before.uid_next);
            assert!(after.messages[0].flags.seen);
            assert_eq!(
                crate::read_blob(&store, user, "INBOX", "imported")
                    .await
                    .unwrap(),
                b"original body"
            );
            crate::delete_blob(&store, user, "imported").await.unwrap();
            assert!(list_mailbox_messages(&store, user, "INBOX")
                .await
                .unwrap()
                .messages
                .is_empty());
            fs::write(
                paths.cur.join(format!("deleted{marker}ST")),
                b"deleted body",
            )
            .await
            .unwrap();
            assert_eq!(expunge_deleted(&store, user, "INBOX").await.unwrap(), 1);
            assert_eq!(expunge_deleted(&store, user, "INBOX").await.unwrap(), 0);
        }
    }

    // Exercise the real filesystem operations with Windows-safe names (#254).
    #[tokio::test]
    async fn seen_message_survives_restart_move_copy_and_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let user = "u@test";
        let body = b"Subject: test\r\n\r\nmessage body";
        let store = MailboxStore::new(tmp.path());
        write_blob(&store, user, "message-id", body).await.unwrap();
        let before = list_mailbox_messages(&store, user, "INBOX").await.unwrap();
        let uid = before.messages[0].uid;
        store_add_flags(&store, user, "INBOX", "message-id", true, false)
            .await
            .unwrap();
        let seen = list_mailbox_messages(&store, user, "INBOX").await.unwrap();
        assert_eq!(seen.messages.len(), 1);
        assert_eq!(seen.messages[0].uid, uid);
        assert!(seen.messages[0].flags.seen);
        assert_eq!(seen.uid_next, before.uid_next);
        if cfg!(windows) {
            assert_eq!(seen.messages[0].filename, "message-id!2,S");
        } else {
            assert_eq!(seen.messages[0].filename, "message-id:2,S");
        }
        drop(store);

        let store = MailboxStore::new(tmp.path());
        let reopened = list_mailbox_messages(&store, user, "INBOX").await.unwrap();
        assert_eq!(reopened.messages.len(), 1);
        assert_eq!(reopened.messages[0].uid, uid);
        assert_eq!(reopened.uid_next, before.uid_next);
        assert!(reopened.messages[0].flags.seen);
        assert_eq!(
            crate::read_blob(&store, user, "INBOX", "message-id")
                .await
                .unwrap(),
            body
        );
        assert_eq!(
            crate::read_blob_known(&store, user, "INBOX", &reopened.messages[0].filename)
                .await
                .unwrap()
                .unwrap(),
            body
        );
        // Repeated STORE must still find the renamed message.
        store_add_flags(&store, user, "INBOX", "message-id", true, false)
            .await
            .unwrap();
        move_message(&store, user, "INBOX", "DeltaChat", "message-id")
            .await
            .unwrap();
        assert!(list_mailbox_messages(&store, user, "INBOX")
            .await
            .unwrap()
            .messages
            .is_empty());
        let moved = list_mailbox_messages(&store, user, "DeltaChat")
            .await
            .unwrap();
        assert_eq!(moved.messages.len(), 1);
        assert!(moved.messages[0].flags.seen);
        assert_eq!(
            crate::read_blob(&store, user, "DeltaChat", "message-id")
                .await
                .unwrap(),
            body
        );
        let copied_id = copy_message(&store, user, "DeltaChat", "INBOX", "message-id")
            .await
            .unwrap();
        assert_eq!(
            crate::read_blob(&store, user, "INBOX", &copied_id)
                .await
                .unwrap(),
            body
        );
        store_add_flags(&store, user, "DeltaChat", "message-id", false, true)
            .await
            .unwrap();
        assert!(list_mailbox_messages(&store, user, "DeltaChat")
            .await
            .unwrap()
            .messages
            .is_empty());
        crate::delete_blob(&store, user, &copied_id).await.unwrap();
        assert!(list_mailbox_messages(&store, user, "INBOX")
            .await
            .unwrap()
            .messages
            .is_empty());
    }

    /// P11-UT14: list_mailbox_messages serves cached listing when mtimes unchanged.
    #[tokio::test]
    async fn p11_ut14_list_mailbox_messages_uses_mtime_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        write_blob(&store, "u@test", "m1", b"x").await.unwrap();

        let first = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(first.messages.len(), 1);

        // Second call hits cache (same dir mtimes).
        let second = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(second.messages.len(), 1);
        assert_eq!(second.messages[0].base_id, first.messages[0].base_id);
        assert_eq!(second.uid_next, first.uid_next);
    }

    /// P11-UT23: listing cache is invalidated after a second write.
    #[tokio::test]
    async fn p11_ut23_list_cache_invalidated_after_write() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        write_blob(&store, "u@test", "m1", b"a").await.unwrap();
        assert_eq!(
            list_mailbox_messages(&store, "u@test", "INBOX")
                .await
                .unwrap()
                .messages
                .len(),
            1
        );

        write_blob(&store, "u@test", "m2", b"b").await.unwrap();
        let after = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(after.messages.len(), 2);
    }

    /// Issue #115: concurrent delivery while listing must not leave IMAP serving a permanently
    /// incomplete cached listing (generation-guarded store + invalidate on write).
    #[tokio::test]
    async fn issue115_concurrent_deliver_and_list_never_loses_message() {
        let tmp = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(MailboxStore::new(tmp.path()));

        // Seed one message so the cache is warm.
        write_blob(&store, "u@test", "seed", b"seed").await.unwrap();
        assert_eq!(
            list_mailbox_messages(&store, "u@test", "INBOX")
                .await
                .unwrap()
                .messages
                .len(),
            1
        );

        let store_w = store.clone();
        let writer = tokio::spawn(async move {
            for i in 0..20 {
                write_blob(&store_w, "u@test", &format!("m{i}"), b"body")
                    .await
                    .unwrap();
            }
        });
        let store_r = store.clone();
        let reader = tokio::spawn(async move {
            for _ in 0..40 {
                let _ = list_mailbox_messages(&store_r, "u@test", "INBOX").await;
                tokio::task::yield_now().await;
            }
        });
        writer.await.unwrap();
        reader.await.unwrap();

        let final_list = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(
            final_list.messages.len(),
            21,
            "all delivered messages must be visible after concurrent list; got {:?}",
            final_list
                .messages
                .iter()
                .map(|m| m.base_id.as_str())
                .collect::<Vec<_>>()
        );
    }

    /// Issue #233: UIDNEXT stays above every assigned UID after the highest message is
    /// deleted and after the mailbox is emptied. The second read of the empty mailbox is a
    /// listing-cache hit, so the counter has to be stored with the message vector.
    #[tokio::test]
    async fn uid_next_survives_deletion_and_cache_hit() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        for id in ["m1", "m2", "m3"] {
            write_blob(&store, "u@test", id, b"body").await.unwrap();
        }
        let before = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(
            before.messages.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(before.uid_next, 4);

        let new_dir = store.maildir_for_user("u@test").new;
        tokio::fs::remove_file(new_dir.join("m3")).await.unwrap();
        // Directory mtime can stay unchanged within one second; delivery and expunge bump the
        // listing generation, which is what forces the next read to reconcile the uidlist.
        store.invalidate_mailbox_listing("u@test", "INBOX");
        let gapped = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(
            gapped.messages.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(gapped.uid_next, 4);

        tokio::fs::remove_file(new_dir.join("m1")).await.unwrap();
        tokio::fs::remove_file(new_dir.join("m2")).await.unwrap();
        store.invalidate_mailbox_listing("u@test", "INBOX");
        let emptied = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert!(emptied.messages.is_empty());
        assert_eq!(emptied.uid_next, 4);
        let cached = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert!(cached.messages.is_empty());
        assert_eq!(cached.uid_next, 4);
    }

    /// Regression: `store_add_flags_known` and `delete_known_messages` avoid O(N^2) directory
    /// scans across both `new/` and `cur/` while keeping UIDNEXT monotonic.
    #[tokio::test]
    async fn known_flag_and_batch_delete_handle_new_and_cur() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        for id in ["k1", "k2", "k3"] {
            write_blob(&store, "u@test", id, b"body").await.unwrap();
        }
        let listed = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(listed.messages.len(), 3);

        // Mark k1 as \Seen -> moves from new/ to cur/
        let flags = store_add_flags_known(
            &store,
            "u@test",
            "INBOX",
            "k1",
            &listed.messages[0].filename,
            true,
            false,
        )
        .await
        .unwrap();
        assert!(flags.seen);
        assert!(!flags.deleted);

        let after_seen = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert_eq!(after_seen.messages.len(), 3);
        let items: Vec<(String, String)> = after_seen
            .messages
            .iter()
            .map(|m| (m.base_id.clone(), m.filename.clone()))
            .collect();
        let deleted = delete_known_messages(&store, "u@test", "INBOX", &items)
            .await
            .unwrap();
        assert_eq!(deleted, 3);

        let emptied = list_mailbox_messages(&store, "u@test", "INBOX")
            .await
            .unwrap();
        assert!(emptied.messages.is_empty());
        assert_eq!(emptied.uid_next, 4);
    }
}
