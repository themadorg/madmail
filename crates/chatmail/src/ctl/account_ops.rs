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

//! Shared account CRUD for operator CLI (mirrors admin `provision` / `delete_account_full`).

use chatmail_db::{passwords, registration_tokens, DbPool};
use chatmail_storage::MailboxStore;
use chatmail_types::Result;

pub async fn delete_account_full(
    pool: &DbPool,
    mailbox: &MailboxStore,
    username: &str,
    reason: &str,
) -> Result<()> {
    let maildir = mailbox.maildir_for_user(username);
    if maildir.root.exists() {
        tokio::fs::remove_dir_all(&maildir.root).await?;
    }
    passwords::delete_user_full(pool, username, reason).await?;
    Ok(())
}

pub async fn provision_account(
    pool: &DbPool,
    mailbox: &MailboxStore,
    username: &str,
    stored_hash: &str,
) -> Result<()> {
    passwords::create_user(pool, username, stored_hash).await?;
    let ready = async {
        create_mail_dir(mailbox, username).await?;
        registration_tokens::ensure_new_account_quota(pool, username).await
    };
    if let Err(e) = ready.await {
        // Do not leave an account that cannot be used.
        let _ = passwords::delete_user(pool, username).await;
        return Err(e);
    }
    Ok(())
}

/// Create the account's mail folders. When root runs the command, the service
/// account gets them: it could not write to folders owned by root (#299).
async fn create_mail_dir(mailbox: &MailboxStore, username: &str) -> Result<()> {
    #[cfg(unix)]
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        let paths = mailbox.maildir_for_user(username);
        return mail_dir::create_as_root(mailbox.state_dir(), &paths)
            .map_err(chatmail_types::ChatmailError::from);
    }
    mailbox.init_user_dir(username).await?;
    Ok(())
}

/// Mail folders made by root in a directory that belongs to the service account.
///
/// The service account can change that directory at any time, so each folder is
/// opened without following links and changed through its descriptor.
#[cfg(unix)]
mod mail_dir {
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd, RawFd};
    use std::path::Path;

    use chatmail_storage::MaildirPaths;

    use crate::ctl::secure_fs::{fchown, fstat, tree_open_dir};

    pub fn create_as_root(state_dir: &Path, paths: &MaildirPaths) -> io::Result<()> {
        create(state_dir, paths, 0, &mut fchown)
    }

    /// Create `mail/` and the folders in `paths`. Those that belong to
    /// `creator` are given to the owner of the state directory.
    ///
    /// `mail` may be a link to another disk. Its target is then left as it is,
    /// and the new folders get the target's owner.
    pub(super) fn create(
        state_dir: &Path,
        paths: &MaildirPaths,
        creator: u32,
        give: &mut dyn FnMut(RawFd, u32, u32) -> io::Result<()>,
    ) -> io::Result<()> {
        let mail_path = state_dir.join("mail");
        let state = OwnedFd::from(File::open(state_dir)?);
        let mut owner = fstat(state.as_raw_fd())?;
        let mut adopt = |dir: &OwnedFd, owner: &libc::stat| {
            let st = fstat(dir.as_raw_fd())?;
            if st.st_uid == creator && owner.st_uid != creator {
                give(dir.as_raw_fd(), owner.st_uid, owner.st_gid)?;
            }
            io::Result::Ok(())
        };

        let mail = if mail_path.is_symlink() {
            let target = OwnedFd::from(File::open(&mail_path)?);
            owner = fstat(target.as_raw_fd())?;
            target
        } else {
            let mail = tree_open_dir(&state, Path::new("mail"), true)?;
            adopt(&mail, &owner)?;
            mail
        };

        for folder in [&paths.cur, &paths.new, &paths.tmp] {
            let rel = folder
                .strip_prefix(&mail_path)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            // The account's folder first, then the folders in it.
            let mut levels: Vec<&Path> = rel
                .ancestors()
                .filter(|p| !p.as_os_str().is_empty())
                .collect();
            levels.reverse();
            for level in levels {
                adopt(&tree_open_dir(&mail, level, true)?, &owner)?;
            }
        }
        Ok(())
    }
}

pub fn is_internal_settings_key(username: &str) -> bool {
    username.starts_with("__") && username.ends_with("__")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatmail_auth::hash_password;
    use chatmail_db::{blocklist, init_memory_db, passwords};

    #[test]
    fn internal_settings_keys_detected() {
        assert!(is_internal_settings_key("__REGISTRATION_OPEN__"));
        assert!(!is_internal_settings_key("user@example.org"));
    }

    /// The folders `create` gave away, with the new owner, for a state directory
    /// of this user where `creator` stands for root.
    #[cfg(unix)]
    fn given(state: &std::path::Path, creator: u32) -> std::io::Result<usize> {
        let paths = MailboxStore::new(state).maildir_for_user("a@example.org");
        let mut n = 0;
        mail_dir::create(state, &paths, creator, &mut |_, _, _| {
            n += 1;
            Ok(())
        })?;
        assert!(paths.cur.is_dir() && paths.new.is_dir() && paths.tmp.is_dir());
        Ok(n)
    }

    /// Nothing changes hands when the state directory belongs to the creator,
    /// or when the folders already belong to somebody else.
    #[cfg(unix)]
    #[test]
    fn mail_dir_keeps_its_owner_when_there_is_nothing_to_give() {
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        for creator in [me, me.wrapping_add(1)] {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(given(dir.path(), creator).unwrap(), 0);
        }
    }

    /// A link inside the mail directory is refused: the service account could
    /// have put it there to make root change another directory.
    #[cfg(unix)]
    #[test]
    fn mail_dir_does_not_follow_a_link_in_the_mail_directory() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("mail")).unwrap();
        let user = MailboxStore::new(dir.path()).maildir_for_user("a@example.org");
        std::os::unix::fs::symlink(other.path(), user.root.parent().unwrap()).unwrap();
        assert!(given(dir.path(), 0).is_err());
        assert_eq!(std::fs::read_dir(other.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn mail_dir_may_be_a_link_to_another_disk() {
        let dir = tempfile::tempdir().unwrap();
        let disk = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(disk.path(), dir.path().join("mail")).unwrap();
        given(dir.path(), 0).unwrap();
        assert_eq!(std::fs::read_dir(disk.path()).unwrap().count(), 1);
    }

    /// Root creates the account, the service account owns the state directory.
    #[cfg(unix)]
    #[tokio::test]
    async fn folders_made_by_root_belong_to_the_state_directory_owner() {
        use std::os::unix::fs::{chown, MetadataExt};
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            return; // Only root can give folders away.
        }
        let dir = tempfile::tempdir().unwrap();
        chown(dir.path(), Some(12345), Some(12346)).unwrap();
        // An earlier version left this one with root.
        std::fs::create_dir(dir.path().join("mail")).unwrap();
        let mailbox = MailboxStore::new(dir.path());
        create_mail_dir(&mailbox, "a@example.org").await.unwrap();
        let paths = mailbox.maildir_for_user("a@example.org");
        let user = paths.root.parent().unwrap();
        for p in [
            &dir.path().join("mail"),
            user,
            &paths.root,
            &paths.cur,
            &paths.new,
            &paths.tmp,
        ] {
            let m = std::fs::metadata(p).unwrap();
            assert_eq!((m.uid(), m.gid()), (12345, 12346), "{}", p.display());
        }
    }

    #[tokio::test]
    async fn account_is_removed_when_its_mail_folder_cannot_be_created() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mail"), b"not a directory").unwrap();
        let pool = init_memory_db().await.unwrap();
        let mailbox = MailboxStore::new(dir.path());
        let user = "a@example.org";
        assert!(provision_account(&pool, &mailbox, user, "x").await.is_err());
        assert!(!passwords::user_exists(&pool, user).await.unwrap());
    }

    #[tokio::test]
    async fn delete_account_full_removes_mail_and_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let pool = init_memory_db().await.unwrap();
        let mailbox = MailboxStore::new(dir.path());
        let user = "gone@example.org";
        let hash = hash_password("secret123456").unwrap();
        provision_account(&pool, &mailbox, user, &hash)
            .await
            .unwrap();
        assert!(mailbox.maildir_for_user(user).root.exists());

        delete_account_full(&pool, &mailbox, user, "test delete")
            .await
            .unwrap();
        assert!(!passwords::user_exists(&pool, user).await.unwrap());
        assert!(!mailbox.maildir_for_user(user).root.exists());
        assert!(blocklist::is_blocked(&pool, user).await.unwrap());
    }
}
