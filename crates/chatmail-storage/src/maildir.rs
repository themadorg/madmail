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

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chatmail_types::{ChatmailError, Result};

use crate::cas::ContentStore;
use crate::fsync_batch::FsyncCoordinator;
use crate::maildir_cache::MaildirListCache;
use crate::storage_policy::StoragePolicy;
use crate::uidlist::UidListStore;

/// Maildir layout under `{state_dir}/mail/{user}/Maildir/`.
#[derive(Debug, Clone)]
pub struct MaildirPaths {
    pub root: PathBuf,
    pub cur: PathBuf,
    pub new: PathBuf,
    pub tmp: PathBuf,
}

#[derive(Debug)]
struct MailboxStoreInner {
    policy: StoragePolicy,
    list_cache: MaildirListCache,
    uidlist: UidListStore,
    fsync: FsyncCoordinator,
    content_store: ContentStore,
}

/// On-disk maildir access with listing cache, fsync policy, and optional CAS dedup.
#[derive(Debug, Clone)]
pub struct MailboxStore {
    state_dir: PathBuf,
    inner: Arc<MailboxStoreInner>,
}

impl MailboxStore {
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self::with_policy(state_dir, StoragePolicy::default())
    }

    pub fn with_policy(state_dir: impl Into<PathBuf>, policy: StoragePolicy) -> Self {
        let state_dir = state_dir.into();
        let fsync_mode = policy.fsync_mode;
        Self {
            state_dir: state_dir.clone(),
            inner: Arc::new(MailboxStoreInner {
                policy,
                list_cache: MaildirListCache::default(),
                uidlist: UidListStore::default(),
                fsync: FsyncCoordinator::new(fsync_mode),
                content_store: ContentStore::new(&state_dir),
            }),
        }
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn policy(&self) -> &StoragePolicy {
        &self.inner.policy
    }

    pub(crate) fn list_cache(&self) -> &MaildirListCache {
        &self.inner.list_cache
    }

    pub(crate) fn uidlist(&self) -> &UidListStore {
        &self.inner.uidlist
    }

    /// Mailbox UIDVALIDITY exposed to the IMAP layer (constant; UIDs are globally stable).
    pub fn uid_validity(&self) -> u32 {
        self.inner.uidlist.uid_validity()
    }

    pub(crate) fn fsync(&self) -> &FsyncCoordinator {
        &self.inner.fsync
    }

    pub(crate) fn content_store(&self) -> &ContentStore {
        &self.inner.content_store
    }

    pub fn invalidate_mailbox_listing(&self, user: &str, mailbox: &str) {
        self.inner.list_cache.invalidate(user, mailbox);
    }

    /// INBOX maildir (`mail/{user}/Maildir/`).
    pub fn maildir_for_user(&self, user: &str) -> MaildirPaths {
        self.maildir_for_mailbox(user, "INBOX")
    }

    /// Per-mailbox maildir (INBOX or `folders/{name}/Maildir/`).
    pub fn maildir_for_mailbox(&self, user: &str, mailbox: &str) -> MaildirPaths {
        let root = if mailbox.eq_ignore_ascii_case("INBOX") {
            self.state_dir
                .join("mail")
                .join(sanitize_user(user))
                .join("Maildir")
        } else {
            self.state_dir
                .join("mail")
                .join(sanitize_user(user))
                .join("folders")
                .join(sanitize_mailbox(mailbox))
                .join("Maildir")
        };
        MaildirPaths {
            cur: root.join("cur"),
            new: root.join("new"),
            tmp: root.join("tmp"),
            root,
        }
    }

    /// Create Maildir tree for a user (`cur`, `new`, `tmp`).
    pub async fn init_user_dir(&self, user: &str) -> Result<MaildirPaths> {
        self.init_mailbox_dir(user, "INBOX").await
    }

    /// Create Maildir tree for a mailbox if missing.
    ///
    /// When the process is running as root (typical for `madmail accounts create`
    /// from an operator shell), newly created directories are chown'd to match
    /// the ownership of `{state_dir}/mail` (or `state_dir` if `mail/` does not
    /// exist yet). This keeps the madmail service user able to deliver into
    /// CLI-provisioned mailboxes.
    pub async fn init_mailbox_dir(&self, user: &str, mailbox: &str) -> Result<MaildirPaths> {
        let paths = self.maildir_for_mailbox(user, mailbox);
        for dir in [&paths.root, &paths.cur, &paths.new, &paths.tmp] {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(ChatmailError::from)?;
        }
        #[cfg(unix)]
        {
            chown_new_mailbox_tree(&self.state_dir, user, mailbox)?;
        }
        Ok(paths)
    }

    /// Sum file sizes under `cur/` and `new/` for quota hydration.
    pub async fn maildir_used_bytes(&self, user: &str) -> Result<u64> {
        let paths = self.maildir_for_user(user);
        let mut total = 0u64;
        for dir in [&paths.cur, &paths.new] {
            if !dir.exists() {
                continue;
            }
            total += dir_size(dir).await?;
        }
        Ok(total)
    }
}

fn sanitize_user(user: &str) -> String {
    user.replace(['/', '\\'], "_")
}

fn sanitize_mailbox(mailbox: &str) -> String {
    mailbox.replace(['/', '\\'], "_")
}

/// When euid is 0, chown the user's mail tree to match `{state_dir}/mail`.
#[cfg(unix)]
fn chown_new_mailbox_tree(state_dir: &Path, user: &str, mailbox: &str) -> Result<()> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }

    let mail_root = state_dir.join("mail");
    let reference = if mail_root.exists() {
        mail_root.as_path()
    } else {
        state_dir
    };
    let meta = std::fs::metadata(reference).map_err(ChatmailError::from)?;
    use std::os::unix::fs::MetadataExt;
    let uid = meta.uid();
    let gid = meta.gid();

    let user_root = mail_root.join(sanitize_user(user));
    let mut targets: Vec<PathBuf> = vec![user_root.clone()];
    if mailbox.eq_ignore_ascii_case("INBOX") {
        let maildir = user_root.join("Maildir");
        targets.push(maildir.clone());
        targets.push(maildir.join("cur"));
        targets.push(maildir.join("new"));
        targets.push(maildir.join("tmp"));
    } else {
        let folders = user_root.join("folders");
        let box_root = folders.join(sanitize_mailbox(mailbox));
        let maildir = box_root.join("Maildir");
        targets.push(folders);
        targets.push(box_root);
        targets.push(maildir.clone());
        targets.push(maildir.join("cur"));
        targets.push(maildir.join("new"));
        targets.push(maildir.join("tmp"));
    }

    for path in targets {
        if path.exists() {
            chown_path(&path, uid, gid)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn chown_path(path: &Path, uid: u32, gid: u32) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        ChatmailError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path contains NUL",
        ))
    })?;
    // SAFETY: c_path is a valid C string; chown is the standard ownership call.
    let rc = unsafe { libc::chown(c_path.as_ptr(), uid, gid) };
    if rc != 0 {
        return Err(ChatmailError::from(std::io::Error::last_os_error()));
    }
    Ok(())
}

/// True if the mailbox has been initialized (Maildir root exists).
pub async fn mailbox_exists(store: &MailboxStore, user: &str, mailbox: &str) -> bool {
    store.maildir_for_mailbox(user, mailbox).root.exists()
}

/// fsync a directory so a preceding `rename`/`hard_link` into it survives a crash.
///
/// Prefer [`FsyncCoordinator::commit_directory`] for policy-aware durability.
#[cfg(unix)]
pub(crate) async fn fsync_dir(dir: &Path) -> Result<()> {
    let dir = tokio::fs::File::open(dir)
        .await
        .map_err(ChatmailError::from)?;
    dir.sync_all().await.map_err(ChatmailError::from)
}

#[cfg(not(unix))]
pub(crate) async fn fsync_dir(_dir: &Path) -> Result<()> {
    Ok(())
}

async fn dir_size(dir: &Path) -> Result<u64> {
    let mut total = 0u64;
    let mut read_dir = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = read_dir.next_entry().await? {
        let meta = entry.metadata().await?;
        if meta.is_file() {
            total += meta.len();
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_policy::FsyncMode;

    /// P2-UT01: Maildir tree is created.
    #[tokio::test]
    async fn p2_ut01_test_maildir_init() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MailboxStore::new(tmp.path());
        let paths = store.init_user_dir("alice@example.org").await.unwrap();

        assert!(paths.cur.is_dir());
        assert!(paths.new.is_dir());
        assert!(paths.tmp.is_dir());
        assert!(paths.root.ends_with("mail/alice@example.org/Maildir"));
    }

    /// P11-UT10: custom storage policy is retained on the store handle.
    #[test]
    fn p11_ut10_mailbox_store_with_policy() {
        let policy = StoragePolicy {
            fsync_mode: FsyncMode::Never,
            cas_enabled: false,
            ..StoragePolicy::default()
        };
        let store = MailboxStore::with_policy("/tmp/x", policy.clone());
        assert_eq!(store.policy().fsync_mode, FsyncMode::Never);
        assert!(!store.policy().cas_enabled);
    }
}
