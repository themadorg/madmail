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
    let paths = store.maildir_for_mailbox(user, mailbox);
    if let Some(cached) = store
        .list_cache()
        .get_if_fresh(user, mailbox, &paths.new, &paths.cur)
        .await
    {
        return Ok(cached);
    }

    // Snapshot generation before the slow sync so a concurrent delivery's invalidate
    // discards any incomplete listing we might try to publish (#115).
    let gen = store.list_cache().generation(user, mailbox);
    let new_mtime = crate::maildir_cache::MaildirListCache::dir_mtime(&paths.new).await;
    let cur_mtime = crate::maildir_cache::MaildirListCache::dir_mtime(&paths.cur).await;
    let (mut messages, mut uid_next) = store.uidlist().sync(user, mailbox, &paths).await?;

    // If the directory changed while we were scanning (or generation advanced), re-sync once
    // so we do not return a half-complete view to IMAP IDLE / FETCH.
    let new_mtime_after = crate::maildir_cache::MaildirListCache::dir_mtime(&paths.new).await;
    let cur_mtime_after = crate::maildir_cache::MaildirListCache::dir_mtime(&paths.cur).await;
    let gen_after = store.list_cache().generation(user, mailbox);
    if gen_after != gen || new_mtime_after != new_mtime || cur_mtime_after != cur_mtime {
        (messages, uid_next) = store.uidlist().sync(user, mailbox, &paths).await?;
        let gen_final = store.list_cache().generation(user, mailbox);
        let new_final = crate::maildir_cache::MaildirListCache::dir_mtime(&paths.new).await;
        let cur_final = crate::maildir_cache::MaildirListCache::dir_mtime(&paths.cur).await;
        let listing = MailboxListing { messages, uid_next };
        store.list_cache().store(
            user,
            mailbox,
            gen_final,
            new_final,
            cur_final,
            listing.clone(),
        );
        return Ok(listing);
    }

    let listing = MailboxListing { messages, uid_next };
    store
        .list_cache()
        .store(user, mailbox, gen, new_mtime, cur_mtime, listing.clone());
    Ok(listing)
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

/// Fast O(N) batch deletion for `UID STORE <range> +FLAGS (\Deleted)`: unlinks all known files
/// in one `spawn_blocking` call, evicts their shared body-cache entries, records O(1) uidlist
/// tombstones, and updates the listing cache incrementally.
pub async fn delete_known_messages(
    store: &MailboxStore,
    user: &str,
    mailbox: &str,
    items: &[(String, String)], // (base_id, filename)
) -> Result<usize> {
    if items.is_empty() {
        return Ok(0);
    }
    let paths = store.maildir_for_mailbox(user, mailbox);
    let paths_io = paths.clone();
    let owned_items: Vec<(String, String)> = items.to_vec();

    struct DeleteBatchOutcome {
        removed: Vec<String>,
        missed: Vec<String>,
        prev_new: Option<DirMtime>,
        prev_cur: Option<DirMtime>,
        after_new: Option<DirMtime>,
        after_cur: Option<DirMtime>,
    }

    let DeleteBatchOutcome {
        removed: mut removed_owned,
        missed: missed_ids,
        prev_new,
        prev_cur,
        mut after_new,
        mut after_cur,
    } = tokio::task::spawn_blocking(move || -> Result<DeleteBatchOutcome> {
        let prev_new = DirMtime::from_std_path(&paths_io.new);
        let prev_cur = DirMtime::from_std_path(&paths_io.cur);
        let mut removed = Vec::with_capacity(owned_items.len());
        let mut missed = Vec::new();
        for (base_id, filename) in owned_items {
            let mut deleted = false;
            for dir in [&paths_io.new, &paths_io.cur] {
                match std::fs::remove_file(dir.join(&filename)) {
                    Ok(()) => {
                        deleted = true;
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(ChatmailError::from(e)),
                }
            }
            if deleted {
                removed.push(base_id);
            } else {
                missed.push(base_id);
            }
        }
        let after_new = DirMtime::from_std_path(&paths_io.new);
        let after_cur = DirMtime::from_std_path(&paths_io.cur);
        Ok(DeleteBatchOutcome {
            removed,
            missed,
            prev_new,
            prev_cur,
            after_new,
            after_cur,
        })
    })
    .await
    .map_err(|e| ChatmailError::storage(format!("delete join: {e}")))??;

    // Fallback scan only for files concurrently renamed between new/ and cur/.
    if !missed_ids.is_empty() {
        for base_id in missed_ids {
            if let Ok((p, _, _)) = locate_message(store, user, mailbox, &base_id).await {
                if fs::remove_file(&p).await.is_ok() {
                    removed_owned.push(base_id);
                }
            }
        }
        (after_new, after_cur) =
            crate::maildir_cache::MaildirListCache::dir_mtime_pair(&paths.new, &paths.cur).await;
    }

    if !removed_owned.is_empty() {
        let removed_refs: Vec<&str> = removed_owned.iter().map(String::as_str).collect();
        store.body_cache().remove_many(user, &removed_refs);
        let _ = store
            .uidlist()
            .remove_batch(user, mailbox, &paths, &removed_refs)
            .await;
        store.list_cache().record_deleted(
            user,
            mailbox,
            prev_new,
            prev_cur,
            after_new,
            after_cur,
            &removed_refs,
        );
    }
    Ok(removed_owned.len())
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
