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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chatmail_types::{ChatmailError, Result};
use dashmap::{DashMap, DashSet};

use crate::body_cache::BodyCache;
use crate::cas::ContentStore;
use crate::fsync_batch::{probe_single_journal_fs, FsyncCoordinator};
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
    body_cache: BodyCache,
    uidlist: UidListStore,
    fsync: FsyncCoordinator,
    content_store: ContentStore,
    inbox_paths: DashMap<String, Arc<MaildirPaths>>,
    initialized_inboxes: DashSet<String>,
    initialized_dirs: DashSet<(String, String)>,
    stage_dir_initialized: AtomicBool,
}

impl Drop for MailboxStoreInner {
    fn drop(&mut self) {
        self.uidlist.flush_all_blocking();
        self.fsync.flush_pending_blocking();
    }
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
        let single_journal = probe_single_journal_fs(&state_dir);
        Self {
            state_dir: state_dir.clone(),
            inner: Arc::new(MailboxStoreInner {
                policy,
                list_cache: MaildirListCache::default(),
                body_cache: BodyCache::default(),
                uidlist: UidListStore::default(),
                fsync: FsyncCoordinator::with_single_journal(fsync_mode, single_journal),
                content_store: ContentStore::new(&state_dir),
                inbox_paths: DashMap::new(),
                initialized_inboxes: DashSet::new(),
                initialized_dirs: DashSet::new(),
                stage_dir_initialized: AtomicBool::new(false),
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

    pub fn body_cache(&self) -> &BodyCache {
        &self.inner.body_cache
    }

    pub(crate) fn uidlist(&self) -> &UidListStore {
        &self.inner.uidlist
    }

    /// Mailbox UIDVALIDITY exposed to the IMAP layer (constant; UIDs are globally stable).
    pub fn uid_validity(&self) -> u32 {
        self.inner.uidlist.uid_validity()
    }

    pub fn fsync(&self) -> &FsyncCoordinator {
        &self.inner.fsync
    }

    pub(crate) fn content_store(&self) -> &ContentStore {
        &self.inner.content_store
    }

    pub fn invalidate_mailbox_listing(&self, user: &str, mailbox: &str) {
        self.inner.list_cache.invalidate(user, mailbox);
    }

    /// Flush all buffered uidlist updates and deferred file/directory fsyncs to disk.
    pub async fn flush_pending(&self) -> Result<()> {
        let uidlist = self.inner.uidlist.clone();
        tokio::task::spawn_blocking(move || uidlist.flush_all_blocking())
            .await
            .map_err(|e| ChatmailError::storage(format!("uidlist flush join: {e}")))?;
        self.inner.fsync.flush_pending().await
    }

    /// INBOX maildir (`mail/{user}/Maildir/`).
    pub fn maildir_for_user(&self, user: &str) -> MaildirPaths {
        self.maildir_for_mailbox(user, "INBOX")
    }

    /// Cached shared `MaildirPaths` for hot internal paths (`INBOX` borrows `&str` with zero
    /// heap allocations after first touch).
    pub(crate) fn maildir_paths_shared(&self, user: &str, mailbox: &str) -> Arc<MaildirPaths> {
        if mailbox.eq_ignore_ascii_case("INBOX") {
            if let Some(p) = self.inner.inbox_paths.get(user) {
                return Arc::clone(p.value());
            }
            let built = Arc::new(self.build_maildir_paths(user, "INBOX"));
            return Arc::clone(
                self.inner
                    .inbox_paths
                    .entry(user.to_string())
                    .or_insert(built)
                    .value(),
            );
        }
        Arc::new(self.build_maildir_paths(user, mailbox))
    }

    fn build_maildir_paths(&self, user: &str, mailbox: &str) -> MaildirPaths {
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

    /// Per-mailbox maildir (INBOX or `folders/{name}/Maildir/`).
    pub fn maildir_for_mailbox(&self, user: &str, mailbox: &str) -> MaildirPaths {
        if mailbox.eq_ignore_ascii_case("INBOX") {
            (*self.maildir_paths_shared(user, "INBOX")).clone()
        } else {
            self.build_maildir_paths(user, mailbox)
        }
    }

    /// Create Maildir tree for a user (`cur`, `new`, `tmp`).
    pub async fn init_user_dir(&self, user: &str) -> Result<MaildirPaths> {
        self.init_mailbox_dir(user, "INBOX").await
    }

    /// Create Maildir tree for a mailbox if missing (cached in memory after first init).
    pub async fn init_mailbox_dir(&self, user: &str, mailbox: &str) -> Result<MaildirPaths> {
        let paths = self.maildir_for_mailbox(user, mailbox);
        if self.is_dir_initialized(user, mailbox) {
            return Ok(paths);
        }
        for dir in [&paths.root, &paths.cur, &paths.new, &paths.tmp] {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(ChatmailError::from)?;
        }
        self.mark_dir_initialized(user, mailbox);
        Ok(paths)
    }

    /// Evict a mailbox from the initialized-dir cache (e.g. after external purge).
    pub fn evict_initialized_dir(&self, user: &str, mailbox: &str) {
        if mailbox.eq_ignore_ascii_case("INBOX") {
            self.inner.initialized_inboxes.remove(user);
        } else {
            self.inner
                .initialized_dirs
                .remove(&(user.to_string(), mailbox.to_string()));
        }
    }

    pub(crate) fn is_dir_initialized(&self, user: &str, mailbox: &str) -> bool {
        if mailbox.eq_ignore_ascii_case("INBOX") {
            self.inner.initialized_inboxes.contains(user)
        } else {
            self.inner
                .initialized_dirs
                .contains(&(user.to_string(), mailbox.to_string()))
        }
    }

    pub(crate) fn mark_dir_initialized(&self, user: &str, mailbox: &str) {
        if mailbox.eq_ignore_ascii_case("INBOX") {
            self.inner.initialized_inboxes.insert(user.to_string());
        } else {
            self.inner
                .initialized_dirs
                .insert((user.to_string(), mailbox.to_string()));
        }
    }

    pub(crate) fn is_stage_dir_initialized(&self) -> bool {
        self.inner.stage_dir_initialized.load(Ordering::Acquire)
    }

    pub(crate) fn mark_stage_dir_initialized(&self) {
        self.inner
            .stage_dir_initialized
            .store(true, Ordering::Release);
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
