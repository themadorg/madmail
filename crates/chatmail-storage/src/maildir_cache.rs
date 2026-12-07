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

//! Maildir listing cache keyed on directory mtimes (Dovecot `DIR_MTIME_CHANGED` fast path)
//! plus a per-mailbox generation counter so concurrent delivery cannot re-poison the cache.
//!
//! ## Why a generation?
//!
//! Directory mtime alone is not enough:
//! 1. Some filesystems only update mtime at 1-second resolution — two deliveries in the same
//!    second can leave the cached listing missing the newer message while mtime still "matches".
//! 2. A concurrent `list_mailbox_messages` that started before a delivery can finish its
//!    `uidlist::sync` *after* `invalidate`, then `store` an incomplete listing under the new
//!    mtime. Subsequent hits serve that incomplete set until the next invalidate (#115).
//!
//! Every invalidate bumps the generation. `store` only inserts when the caller's generation
//! still matches, so a listing that raced with delivery never becomes the cached view.

use std::path::Path;
use std::time::SystemTime;

use dashmap::DashMap;

use crate::maildir_message::{MailboxListing, StoredMessage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirMtime {
    secs: u64,
    nanos: u32,
}

impl DirMtime {
    fn from_system_time(t: SystemTime) -> Self {
        let dur = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        Self {
            secs: dur.as_secs(),
            nanos: dur.subsec_nanos(),
        }
    }

    pub(crate) fn from_std_path(path: &Path) -> Option<Self> {
        std::fs::metadata(path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map(Self::from_system_time)
    }
}

#[derive(Debug, Clone)]
struct CachedListing {
    /// Generation observed when this entry was written; must match current gen on hit.
    generation: u64,
    new_mtime: Option<DirMtime>,
    cur_mtime: Option<DirMtime>,
    messages: Vec<StoredMessage>,
    /// Next UID snapshotted with `messages`. A cache hit must not recompute this from the
    /// highest remaining UID: deletions leave gaps, and an empty mailbox is not UID 1 again.
    uid_next: u32,
}

#[derive(Debug, Default)]
struct MailboxSlot {
    /// Monotonic per-mailbox epoch; bumped on every `invalidate`, `record_delivered`,
    /// and `record_deleted`.
    generation: u64,
    /// Monotonic epoch bumped on `invalidate` and `record_deleted` (not `record_delivered`).
    /// Prevents an in-flight delivery callback from re-inserting a message that was already
    /// deleted within the same filesystem mtime tick.
    mutation_epoch: u64,
    cached: Option<CachedListing>,
}

/// Per-mailbox listing cache invalidated when `new/` or `cur/` change (or on explicit bump).
///
/// Storing `generation`, `mutation_epoch`, and `cached` inside one `DashMap` slot protects
/// all generation checks and cache updates under a single shard lock, eliminating TOCTOU
/// races between concurrent `store`, `invalidate`, `record_delivered`, and `record_deleted`.
#[derive(Debug, Default)]
pub struct MaildirListCache {
    slots: DashMap<(String, String), MailboxSlot>,
}

impl MaildirListCache {
    fn key(user: &str, mailbox: &str) -> (String, String) {
        (user.to_string(), mailbox.to_string())
    }

    /// Current generation for `(user, mailbox)` (0 if never mutated).
    pub fn generation(&self, user: &str, mailbox: &str) -> u64 {
        self.slots
            .get(&Self::key(user, mailbox))
            .map(|s| s.generation)
            .unwrap_or(0)
    }

    /// Current non-delivery mutation epoch for `(user, mailbox)` (0 if never deleted/invalidated).
    pub(crate) fn mutation_epoch(&self, user: &str, mailbox: &str) -> u64 {
        self.slots
            .get(&Self::key(user, mailbox))
            .map(|s| s.mutation_epoch)
            .unwrap_or(0)
    }

    pub fn invalidate(&self, user: &str, mailbox: &str) {
        let key = Self::key(user, mailbox);
        let mut slot = self.slots.entry(key).or_default();
        slot.generation += 1;
        slot.mutation_epoch += 1;
        slot.cached = None;
    }

    #[cfg(test)]
    pub(crate) async fn dir_mtime(path: &Path) -> Option<DirMtime> {
        let p = path.to_path_buf();
        tokio::task::spawn_blocking(move || DirMtime::from_std_path(&p))
            .await
            .ok()
            .flatten()
    }

    pub(crate) async fn dir_mtime_pair(
        new_dir: &Path,
        cur_dir: &Path,
    ) -> (Option<DirMtime>, Option<DirMtime>) {
        let n = new_dir.to_path_buf();
        let c = cur_dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            (DirMtime::from_std_path(&n), DirMtime::from_std_path(&c))
        })
        .await
        .unwrap_or((None, None))
    }

    /// Incrementally append a newly delivered message to the cached listing when the cache
    /// already holds a fresh snapshot matching `prev_new_mtime` and no concurrent delete or
    /// invalidation changed `mutation_epoch`. Always bumps `generation` so any concurrent
    /// `uidlist::sync` still cannot re-poison the cache (#115).
    /// Falls back to full invalidation on cold cache, epoch mismatch, or mtime mismatch.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_delivered(
        &self,
        user: &str,
        mailbox: &str,
        expected_mutation_epoch: u64,
        prev_new_mtime: Option<DirMtime>,
        new_mtime_after: Option<DirMtime>,
        msg: StoredMessage,
        uid_next: u32,
    ) {
        let key = Self::key(user, mailbox);
        let mut slot = self.slots.entry(key).or_default();
        slot.generation += 1;
        let new_gen = slot.generation;
        if slot.mutation_epoch == expected_mutation_epoch && new_mtime_after.is_some() {
            if let Some(entry) = slot.cached.as_mut() {
                if entry.new_mtime == prev_new_mtime {
                    entry.generation = new_gen;
                    entry.new_mtime = new_mtime_after;
                    if !entry.messages.iter().any(|m| m.base_id == msg.base_id) {
                        entry.messages.push(msg);
                        if entry.messages.len() >= 2
                            && entry.messages[entry.messages.len() - 2].uid
                                > entry.messages[entry.messages.len() - 1].uid
                        {
                            entry.messages.sort_by_key(|m| m.uid);
                        }
                    }
                    if uid_next > entry.uid_next {
                        entry.uid_next = uid_next;
                    }
                    return;
                }
            }
        }
        slot.cached = None;
    }

    /// Incrementally remove deleted messages from the cached listing when mtimes match.
    /// Always bumps `generation` and `mutation_epoch`, falling back to invalidation on mismatch.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_deleted(
        &self,
        user: &str,
        mailbox: &str,
        prev_new_mtime: Option<DirMtime>,
        prev_cur_mtime: Option<DirMtime>,
        new_mtime_after: Option<DirMtime>,
        cur_mtime_after: Option<DirMtime>,
        removed_base_ids: &[&str],
    ) {
        let key = Self::key(user, mailbox);
        let mut slot = self.slots.entry(key).or_default();
        slot.generation += 1;
        slot.mutation_epoch += 1;
        let new_gen = slot.generation;
        if let Some(entry) = slot.cached.as_mut() {
            if entry.new_mtime == prev_new_mtime && entry.cur_mtime == prev_cur_mtime {
                entry.generation = new_gen;
                entry.new_mtime = new_mtime_after;
                entry.cur_mtime = cur_mtime_after;
                entry
                    .messages
                    .retain(|m| !removed_base_ids.contains(&m.base_id.as_str()));
                return;
            }
        }
        slot.cached = None;
    }

    pub async fn get_if_fresh(
        &self,
        user: &str,
        mailbox: &str,
        new_dir: &Path,
        cur_dir: &Path,
    ) -> Option<MailboxListing> {
        // Read mtimes in one blocking syscall pair before locking the shard.
        let (new_mtime, cur_mtime) = Self::dir_mtime_pair(new_dir, cur_dir).await;
        let key = Self::key(user, mailbox);
        let slot = self.slots.get(&key)?;
        let cached = slot.cached.as_ref()?;
        if cached.generation == slot.generation
            && cached.new_mtime == new_mtime
            && cached.cur_mtime == cur_mtime
        {
            Some(MailboxListing {
                messages: cached.messages.clone(),
                uid_next: cached.uid_next,
            })
        } else {
            None
        }
    }

    /// Cache `listing` only if `expected_generation` is still the live generation for this
    /// mailbox. Callers snapshot the generation *before* a slow `uidlist::sync` so a concurrent
    /// delivery's invalidate discards the incomplete listing.
    pub(crate) fn store(
        &self,
        user: &str,
        mailbox: &str,
        expected_generation: u64,
        new_mtime: Option<DirMtime>,
        cur_mtime: Option<DirMtime>,
        listing: MailboxListing,
    ) {
        let key = Self::key(user, mailbox);
        let mut slot = self.slots.entry(key).or_default();
        if slot.generation != expected_generation {
            return;
        }
        slot.cached = Some(CachedListing {
            generation: expected_generation,
            new_mtime,
            cur_mtime,
            messages: listing.messages,
            uid_next: listing.uid_next,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maildir_message::{MailboxListing, MaildirFlags, StoredMessage};
    use std::time::SystemTime;

    fn sample_msg(id: &str) -> StoredMessage {
        StoredMessage {
            uid: 1,
            base_id: id.to_string(),
            filename: id.to_string(),
            size: 1,
            internal_date: SystemTime::now(),
            flags: MaildirFlags::default(),
        }
    }

    fn listed(msgs: Vec<StoredMessage>, uid_next: u32) -> MailboxListing {
        MailboxListing {
            messages: msgs,
            uid_next,
        }
    }

    /// P11-UT04: listing cache hits when directory mtimes are unchanged.
    #[tokio::test]
    async fn p11_ut04_list_cache_hits_on_unchanged_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let new_dir = tmp.path().join("new");
        let cur_dir = tmp.path().join("cur");
        tokio::fs::create_dir_all(&new_dir).await.unwrap();
        tokio::fs::create_dir_all(&cur_dir).await.unwrap();

        let cache = MaildirListCache::default();
        let gen = cache.generation("u@test", "INBOX");
        let new_mtime = MaildirListCache::dir_mtime(&new_dir).await;
        let cur_mtime = MaildirListCache::dir_mtime(&cur_dir).await;
        let msgs = vec![sample_msg("a")];
        cache.store(
            "u@test",
            "INBOX",
            gen,
            new_mtime,
            cur_mtime,
            listed(msgs.clone(), 7),
        );

        let hit = cache
            .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
            .await
            .unwrap();
        assert_eq!(hit.messages.len(), 1);
        assert_eq!(hit.messages[0].base_id, "a");
        assert_eq!(hit.uid_next, 7);
    }

    /// P11-UT05: cache miss after a new message changes `new/` mtime.
    #[tokio::test]
    async fn p11_ut05_list_cache_misses_after_directory_change() {
        let tmp = tempfile::tempdir().unwrap();
        let new_dir = tmp.path().join("new");
        let cur_dir = tmp.path().join("cur");
        tokio::fs::create_dir_all(&new_dir).await.unwrap();
        tokio::fs::create_dir_all(&cur_dir).await.unwrap();

        let cache = MaildirListCache::default();
        let gen = cache.generation("u@test", "INBOX");
        let new_mtime = MaildirListCache::dir_mtime(&new_dir).await;
        let cur_mtime = MaildirListCache::dir_mtime(&cur_dir).await;
        cache.store(
            "u@test",
            "INBOX",
            gen,
            new_mtime,
            cur_mtime,
            listed(vec![sample_msg("old")], 2),
        );

        tokio::fs::write(new_dir.join("msg"), b"x").await.unwrap();
        // Some filesystems keep the same second-granularity mtime; invalidate is the
        // production signal. Mimic a delivery that also bumps generation.
        cache.invalidate("u@test", "INBOX");

        assert!(cache
            .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
            .await
            .is_none());
    }

    /// Issue #115: a listing that races with delivery must not re-poison the cache after
    /// invalidate (stale incomplete listing under a matching mtime).
    #[tokio::test]
    async fn store_after_invalidate_is_discarded() {
        let tmp = tempfile::tempdir().unwrap();
        let new_dir = tmp.path().join("new");
        let cur_dir = tmp.path().join("cur");
        tokio::fs::create_dir_all(&new_dir).await.unwrap();
        tokio::fs::create_dir_all(&cur_dir).await.unwrap();

        let cache = MaildirListCache::default();
        let gen_before = cache.generation("u@test", "INBOX");
        let new_mtime = MaildirListCache::dir_mtime(&new_dir).await;
        let cur_mtime = MaildirListCache::dir_mtime(&cur_dir).await;

        // Delivery lands and invalidates while a concurrent list still holds gen_before.
        cache.invalidate("u@test", "INBOX");
        assert_ne!(cache.generation("u@test", "INBOX"), gen_before);

        // Incomplete listing tries to publish under the old generation — must be ignored.
        cache.store(
            "u@test",
            "INBOX",
            gen_before,
            new_mtime,
            cur_mtime,
            listed(vec![sample_msg("stale-only")], 2),
        );
        assert!(
            cache
                .slots
                .get(&("u@test".into(), "INBOX".into()))
                .and_then(|s| s.cached.as_ref().map(|_| ()))
                .is_none(),
            "store with stale generation must not insert"
        );

        // A correct post-delivery listing uses the new generation.
        let gen_after = cache.generation("u@test", "INBOX");
        cache.store(
            "u@test",
            "INBOX",
            gen_after,
            new_mtime,
            cur_mtime,
            listed(vec![sample_msg("fresh")], 4),
        );
        let hit = cache
            .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
            .await
            .expect("fresh listing should hit");
        assert_eq!(hit.messages.len(), 1);
        assert_eq!(hit.messages[0].base_id, "fresh");
        assert_eq!(hit.uid_next, 4);
    }

    /// Same-second mtime: invalidate alone must force a miss even when dir mtime is unchanged.
    #[tokio::test]
    async fn invalidate_misses_even_when_mtime_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let new_dir = tmp.path().join("new");
        let cur_dir = tmp.path().join("cur");
        tokio::fs::create_dir_all(&new_dir).await.unwrap();
        tokio::fs::create_dir_all(&cur_dir).await.unwrap();

        let cache = MaildirListCache::default();
        let gen = cache.generation("u@test", "INBOX");
        let new_mtime = MaildirListCache::dir_mtime(&new_dir).await;
        let cur_mtime = MaildirListCache::dir_mtime(&cur_dir).await;
        cache.store(
            "u@test",
            "INBOX",
            gen,
            new_mtime,
            cur_mtime,
            listed(vec![sample_msg("a")], 2),
        );
        assert!(cache
            .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
            .await
            .is_some());

        cache.invalidate("u@test", "INBOX");
        assert!(cache
            .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
            .await
            .is_none());
    }

    /// `get_if_fresh` must not hold a DashMap shard guard across `.await`: a concurrent `store` on
    /// the same shard would block a single-worker runtime forever. Reproduce and bound with a
    /// watchdog — the buggy ordering hangs, the fixed ordering completes.
    #[test]
    fn get_if_fresh_does_not_deadlock_store() {
        let worker = std::thread::spawn(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let tmp = tempfile::tempdir().unwrap();
                let new_dir = tmp.path().join("new");
                let cur_dir = tmp.path().join("cur");
                tokio::fs::create_dir_all(&new_dir).await.unwrap();
                tokio::fs::create_dir_all(&cur_dir).await.unwrap();

                let cache = std::sync::Arc::new(MaildirListCache::default());
                let m = MaildirListCache::dir_mtime(&new_dir).await;
                let gen = cache.generation("u@test", "INBOX");
                cache.store(
                    "u@test",
                    "INBOX",
                    gen,
                    m,
                    m,
                    listed(vec![sample_msg("a")], 2),
                );

                let reader = {
                    let cache = cache.clone();
                    let new_dir = new_dir.clone();
                    let cur_dir = cur_dir.clone();
                    tokio::spawn(async move {
                        cache
                            .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
                            .await
                    })
                };
                let writer = {
                    let cache = cache.clone();
                    tokio::spawn(async move {
                        for i in 0..50 {
                            let g = cache.generation("u@test", "INBOX");
                            cache.store(
                                "u@test",
                                "INBOX",
                                g,
                                None,
                                None,
                                listed(vec![sample_msg("b")], 3),
                            );
                            cache.invalidate("u@test", "INBOX");
                            if i % 7 == 0 {
                                tokio::task::yield_now().await;
                            }
                        }
                    })
                };
                let _ = reader.await;
                let _ = writer.await;
            });
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !worker.is_finished() {
            if std::time::Instant::now() > deadline {
                panic!("get_if_fresh deadlocked with a concurrent store");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        worker.join().unwrap();
    }

    /// P11-UT06: explicit invalidation drops cached listing.
    #[tokio::test]
    async fn p11_ut06_invalidate_clears_entry() {
        let cache = MaildirListCache::default();
        let gen = cache.generation("u@test", "INBOX");
        cache.store(
            "u@test",
            "INBOX",
            gen,
            None,
            None,
            listed(vec![sample_msg("x")], 2),
        );
        cache.invalidate("u@test", "INBOX");
        assert!(cache
            .slots
            .get(&("u@test".into(), "INBOX".into()))
            .and_then(|s| s.cached.as_ref().map(|_| ()))
            .is_none());
    }

    /// Late `record_delivered` after a concurrent `record_deleted` on the same mtime tick
    /// must invalidate instead of resurrecting the deleted message.
    #[tokio::test]
    async fn late_record_delivered_after_delete_does_not_resurrect() {
        let tmp = tempfile::tempdir().unwrap();
        let new_dir = tmp.path().join("new");
        let cur_dir = tmp.path().join("cur");
        tokio::fs::create_dir_all(&new_dir).await.unwrap();
        tokio::fs::create_dir_all(&cur_dir).await.unwrap();

        let cache = MaildirListCache::default();
        let m_new = MaildirListCache::dir_mtime(&new_dir).await;
        let m_cur = MaildirListCache::dir_mtime(&cur_dir).await;
        let gen = cache.generation("u@test", "INBOX");
        let mut msg = sample_msg("m1");
        msg.uid = 1;
        cache.store(
            "u@test",
            "INBOX",
            gen,
            m_new,
            m_cur,
            listed(vec![msg.clone()], 2),
        );

        let epoch_before_delete = cache.mutation_epoch("u@test", "INBOX");
        cache.record_deleted("u@test", "INBOX", m_new, m_cur, m_new, m_cur, &["m1"]);

        // Delayed delivery callback arrives with stale mutation_epoch and same coarse mtime.
        cache.record_delivered("u@test", "INBOX", epoch_before_delete, m_new, m_new, msg, 2);

        assert!(
            cache
                .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
                .await
                .is_none(),
            "stale record_delivered must invalidate instead of re-inserting deleted msg"
        );
    }
}
