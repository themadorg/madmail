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

use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use dashmap::DashMap;

use crate::maildir_message::{
    MailboxListing, MailboxMessages, SharedMailboxListing, StoredMessage,
};

/// Maximum number of recently-deleted `base_id`s tracked per mailbox slot so overlapping
/// delivery + delete operations on *different* messages keep the cache warm without ever
/// resurrecting a message whose delete raced ahead of its own delivery callback.
const RECENTLY_DELETED_CAP: usize = 64;

/// How long an in-process verified maildir listing is trusted without repeating `stat(new)` /
/// `stat(cur)` on every single message (mirrors Dovecot's `maildir_stat_dirs=no` fast path).
/// Explicit `invalidate()` still takes effect immediately, and any out-of-process external file
/// changes are picked up on the next re-check after this window.
const MTIME_RECHECK_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    /// Last time `new/` and `cur/` mtimes were verified on disk.
    verified_at: Instant,
    /// True when incremental in-process updates skipped `stat(new)` within `MTIME_RECHECK_INTERVAL`;
    /// forces one clean `uidlist.sync()` once `MTIME_RECHECK_INTERVAL` elapses.
    mtime_stale: bool,
    messages: MailboxMessages,
    /// Next UID snapshotted with `messages`. A cache hit must not recompute this from the
    /// highest remaining UID: deletions leave gaps, and an empty mailbox is not UID 1 again.
    uid_next: u32,
}

#[derive(Debug, Default)]
struct MailboxSlot {
    /// Monotonic per-mailbox epoch; bumped on every `invalidate`, `record_delivered`,
    /// and `record_deleted`.
    generation: u64,
    /// Monotonic epoch bumped ONLY on explicit `invalidate()` (moves, flag renames, external
    /// resets).
    invalidate_epoch: u64,
    /// Monotonic epoch bumped on `record_deleted` (and `invalidate`).
    delete_epoch: u64,
    /// Monotonic counter bumped on every in-process `record_delivered`.
    delivery_gen: u64,
    /// Active in-process `hard_link` / `unlink` mutations currently executing against `new/`.
    /// While > 0, `get_if_fresh_shared` recognizes forward `new_mtime` movement as our own
    /// in-flight mutation rather than an external writer, preventing spurious `uidlist.sync()`
    /// storms during overlapping deliver + delete bursts.
    in_flight_mutations: u32,
    /// Bounded ring of recently deleted `base_id`s so `record_delivered_snap` can distinguish
    /// "this exact message was already deleted" (must invalidate) from "a different earlier
    /// message was deleted while this new message was being delivered" (keep cache warm!).
    recently_deleted: VecDeque<String>,
    cached: Option<CachedListing>,
}

/// Snapshot captured before a fan-out delivery or delete touches a mailbox's `new/` dir.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DeliveryCacheSnapshot {
    pub invalidate_epoch: u64,
    pub delete_epoch: u64,
    pub delivery_gen: u64,
    pub has_cached: bool,
    /// True when the cached listing was verified within `MTIME_RECHECK_INTERVAL`, allowing the
    /// caller to skip pre/post `stat(new)` syscalls on the hot group path.
    pub skip_stat: bool,
}

/// Per-mailbox listing cache invalidated when `new/` or `cur/` change (or on explicit bump).
///
/// Storing `generation`, `mutation_epoch`, `delivery_gen`, and `cached` inside one `DashMap` slot
/// protects all generation checks and cache updates under a single shard lock. `INBOX` (the 99.9%
/// hot path) uses a dedicated `DashMap<String, MailboxSlot>` so reads borrow `&str` with zero
/// heap allocations.
#[derive(Debug, Default)]
pub struct MaildirListCache {
    inbox_slots: DashMap<String, MailboxSlot>,
    folder_slots: DashMap<(String, String), MailboxSlot>,
}

impl MaildirListCache {
    #[inline]
    fn is_inbox(mailbox: &str) -> bool {
        mailbox.eq_ignore_ascii_case("INBOX")
    }

    fn folder_key(user: &str, mailbox: &str) -> (String, String) {
        (user.to_string(), mailbox.to_string())
    }

    /// Current generation for `(user, mailbox)` (0 if never mutated).
    pub fn generation(&self, user: &str, mailbox: &str) -> u64 {
        if Self::is_inbox(mailbox) {
            self.inbox_slots
                .get(user)
                .map(|s| s.generation)
                .unwrap_or(0)
        } else {
            self.folder_slots
                .get(&Self::folder_key(user, mailbox))
                .map(|s| s.generation)
                .unwrap_or(0)
        }
    }

    /// Current non-delivery mutation epoch for `(user, mailbox)` (0 if never deleted/invalidated).
    #[cfg(test)]
    pub(crate) fn mutation_epoch(&self, user: &str, mailbox: &str) -> u64 {
        if Self::is_inbox(mailbox) {
            self.inbox_slots
                .get(user)
                .map(|s| s.delete_epoch)
                .unwrap_or(0)
        } else {
            self.folder_slots
                .get(&Self::folder_key(user, mailbox))
                .map(|s| s.delete_epoch)
                .unwrap_or(0)
        }
    }

    /// Snapshot cache state before linking/unlinking and increment `in_flight_mutations`
    /// if the mailbox is currently cached (must be paired with `end_mutation` or
    /// `record_delivered_snap` / `record_deleted_snap`).
    pub(crate) fn begin_mutation(&self, user: &str, mailbox: &str) -> DeliveryCacheSnapshot {
        let now = Instant::now();
        let make_snap = |slot: &mut MailboxSlot| -> DeliveryCacheSnapshot {
            let (has_cached, skip_stat) = match slot.cached.as_ref() {
                Some(c) => (
                    true,
                    now.duration_since(c.verified_at) < MTIME_RECHECK_INTERVAL,
                ),
                None => (false, false),
            };
            let snap = DeliveryCacheSnapshot {
                invalidate_epoch: slot.invalidate_epoch,
                delete_epoch: slot.delete_epoch,
                delivery_gen: slot.delivery_gen,
                has_cached,
                skip_stat,
            };
            if has_cached {
                slot.in_flight_mutations = slot.in_flight_mutations.saturating_add(1);
            }
            snap
        };
        if Self::is_inbox(mailbox) {
            if let Some(mut slot) = self.inbox_slots.get_mut(user) {
                return make_snap(&mut slot);
            }
        } else if let Some(mut slot) = self.folder_slots.get_mut(&Self::folder_key(user, mailbox)) {
            return make_snap(&mut slot);
        }
        DeliveryCacheSnapshot::default()
    }

    /// Decrement `in_flight_mutations` when an in-flight mutation aborts or does not call
    /// `record_delivered_snap` / `record_deleted_snap`.
    pub(crate) fn end_mutation(&self, user: &str, mailbox: &str, snap: DeliveryCacheSnapshot) {
        if !snap.has_cached {
            return;
        }
        if Self::is_inbox(mailbox) {
            if let Some(mut slot) = self.inbox_slots.get_mut(user) {
                slot.in_flight_mutations = slot.in_flight_mutations.saturating_sub(1);
            }
        } else if let Some(mut slot) = self.folder_slots.get_mut(&Self::folder_key(user, mailbox)) {
            slot.in_flight_mutations = slot.in_flight_mutations.saturating_sub(1);
        }
    }

    /// Read-only snapshot helper (used by tests).
    #[cfg(test)]
    pub(crate) fn snapshot_for_delivery(&self, user: &str, mailbox: &str) -> DeliveryCacheSnapshot {
        let map_slot = |s: &MailboxSlot| DeliveryCacheSnapshot {
            invalidate_epoch: s.invalidate_epoch,
            delete_epoch: s.delete_epoch,
            delivery_gen: s.delivery_gen,
            has_cached: s.cached.is_some(),
            skip_stat: false,
        };
        if Self::is_inbox(mailbox) {
            self.inbox_slots
                .get(user)
                .map(|s| map_slot(&s))
                .unwrap_or_default()
        } else {
            self.folder_slots
                .get(&Self::folder_key(user, mailbox))
                .map(|s| map_slot(&s))
                .unwrap_or_default()
        }
    }

    /// True if `(user, mailbox)` currently holds a cached listing.
    #[cfg(test)]
    pub(crate) fn has_cached(&self, user: &str, mailbox: &str) -> bool {
        if Self::is_inbox(mailbox) {
            self.inbox_slots
                .get(user)
                .is_some_and(|s| s.cached.is_some())
        } else {
            self.folder_slots
                .get(&Self::folder_key(user, mailbox))
                .is_some_and(|s| s.cached.is_some())
        }
    }

    pub fn invalidate(&self, user: &str, mailbox: &str) {
        if Self::is_inbox(mailbox) {
            let mut slot = self.inbox_slots.entry(user.to_string()).or_default();
            slot.generation += 1;
            slot.invalidate_epoch += 1;
            slot.delete_epoch += 1;
            slot.cached = None;
        } else {
            let mut slot = self
                .folder_slots
                .entry(Self::folder_key(user, mailbox))
                .or_default();
            slot.generation += 1;
            slot.invalidate_epoch += 1;
            slot.delete_epoch += 1;
            slot.cached = None;
        }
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
    /// already holds a fresh snapshot. Handles both overlapping multi-sender deliveries AND
    /// overlapping IMAP deletes of *earlier* messages without nuking the cache, while still
    /// invalidating if `msg.base_id` itself was already deleted or an explicit `invalidate()`
    /// occurred (#115).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_delivered_snap(
        &self,
        user: &str,
        mailbox: &str,
        snap: DeliveryCacheSnapshot,
        prev_new_mtime: Option<DirMtime>,
        new_mtime_after: Option<DirMtime>,
        msg: StoredMessage,
        uid_next: u32,
    ) {
        let apply = |slot: &mut MailboxSlot| {
            if snap.has_cached {
                slot.in_flight_mutations = slot.in_flight_mutations.saturating_sub(1);
            }
            slot.generation += 1;
            let new_gen = slot.generation;
            let concurrent_in_process = slot.delivery_gen != snap.delivery_gen
                || slot.delete_epoch != snap.delete_epoch
                || slot.in_flight_mutations > 0;
            slot.delivery_gen += 1;

            let deletes_elapsed = slot.delete_epoch.saturating_sub(snap.delete_epoch);
            let msg_possibly_deleted = deletes_elapsed > 0
                && (deletes_elapsed > RECENTLY_DELETED_CAP as u64
                    || slot.recently_deleted.iter().any(|id| id == &msg.base_id));

            if slot.invalidate_epoch == snap.invalidate_epoch
                && !msg_possibly_deleted
                && (snap.skip_stat || new_mtime_after.is_some())
            {
                if let Some(entry) = slot.cached.as_mut() {
                    // Fast path: within `MTIME_RECHECK_INTERVAL`, callers skipped `stat(new)`.
                    // Mark `mtime_stale` so once the interval elapses a single `uidlist.sync()`
                    // reconciles against disk for any out-of-process external changes.
                    let mtime_ok = if snap.skip_stat {
                        true
                    } else {
                        entry.new_mtime == prev_new_mtime
                            || (concurrent_in_process && entry.new_mtime.is_some())
                    };
                    if mtime_ok {
                        entry.generation = new_gen;
                        if snap.skip_stat {
                            entry.mtime_stale = true;
                        } else {
                            entry.new_mtime = match (entry.new_mtime, new_mtime_after) {
                                (Some(cur), Some(after)) => Some(cur.max(after)),
                                (_, after) => after,
                            };
                        }
                        entry.messages.push_ordered(msg);
                        if uid_next > entry.uid_next {
                            entry.uid_next = uid_next;
                        }
                        return;
                    }
                }
            }
            slot.cached = None;
        };

        if Self::is_inbox(mailbox) {
            let mut slot = self.inbox_slots.entry(user.to_string()).or_default();
            apply(&mut slot);
        } else {
            let mut slot = self
                .folder_slots
                .entry(Self::folder_key(user, mailbox))
                .or_default();
            apply(&mut slot);
        }
    }

    #[cfg(test)]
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
        let (invalidate_epoch, delivery_gen) = if Self::is_inbox(mailbox) {
            self.inbox_slots
                .get(user)
                .map(|s| (s.invalidate_epoch, s.delivery_gen))
                .unwrap_or((0, 0))
        } else {
            self.folder_slots
                .get(&Self::folder_key(user, mailbox))
                .map(|s| (s.invalidate_epoch, s.delivery_gen))
                .unwrap_or((0, 0))
        };
        self.record_delivered_snap(
            user,
            mailbox,
            DeliveryCacheSnapshot {
                invalidate_epoch,
                delete_epoch: expected_mutation_epoch,
                delivery_gen,
                has_cached: false,
                skip_stat: false,
            },
            prev_new_mtime,
            new_mtime_after,
            msg,
            uid_next,
        );
    }

    /// Incrementally remove deleted messages from the cached listing when mtimes match or
    /// moved forward strictly due to overlapping in-process deliveries.
    #[cfg(test)]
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
        let snap = self.snapshot_for_delivery(user, mailbox);
        self.record_deleted_snap(
            user,
            mailbox,
            DeliveryCacheSnapshot {
                has_cached: false,
                ..snap
            },
            true,
            prev_new_mtime,
            prev_cur_mtime,
            new_mtime_after,
            cur_mtime_after,
            removed_base_ids,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_deleted_snap(
        &self,
        user: &str,
        mailbox: &str,
        snap: DeliveryCacheSnapshot,
        check_cur: bool,
        prev_new_mtime: Option<DirMtime>,
        prev_cur_mtime: Option<DirMtime>,
        new_mtime_after: Option<DirMtime>,
        cur_mtime_after: Option<DirMtime>,
        removed_base_ids: &[&str],
    ) -> Option<SharedMailboxListing> {
        let apply = |slot: &mut MailboxSlot| -> Option<SharedMailboxListing> {
            if snap.has_cached {
                slot.in_flight_mutations = slot.in_flight_mutations.saturating_sub(1);
            }
            slot.generation += 1;
            let new_gen = slot.generation;
            let concurrent_in_process = slot.delivery_gen != snap.delivery_gen
                || slot.delete_epoch != snap.delete_epoch
                || slot.in_flight_mutations > 0;
            slot.delete_epoch += 1;
            for &id in removed_base_ids {
                if slot.recently_deleted.len() >= RECENTLY_DELETED_CAP {
                    slot.recently_deleted.pop_front();
                }
                slot.recently_deleted.push_back(id.to_string());
            }

            if slot.invalidate_epoch == snap.invalidate_epoch {
                if let Some(entry) = slot.cached.as_mut() {
                    let new_ok = if snap.skip_stat {
                        true
                    } else {
                        entry.new_mtime == prev_new_mtime
                            || (concurrent_in_process
                                && entry.new_mtime.is_some()
                                && new_mtime_after.is_some())
                    };
                    let cur_ok = !check_cur || snap.skip_stat || entry.cur_mtime == prev_cur_mtime;
                    if new_ok && cur_ok {
                        entry.generation = new_gen;
                        if snap.skip_stat {
                            entry.mtime_stale = true;
                        } else {
                            entry.new_mtime = match (entry.new_mtime, new_mtime_after) {
                                (Some(cur), Some(after)) => Some(cur.max(after)),
                                (_, after) => after,
                            };
                            if check_cur {
                                entry.cur_mtime = cur_mtime_after;
                            }
                        }
                        entry.messages.remove_by_base_ids(removed_base_ids);
                        return Some(SharedMailboxListing {
                            messages: entry.messages.clone(),
                            uid_next: entry.uid_next,
                        });
                    }
                }
            }
            slot.cached = None;
            None
        };

        if Self::is_inbox(mailbox) {
            let mut slot = self.inbox_slots.entry(user.to_string()).or_default();
            apply(&mut slot)
        } else {
            let mut slot = self
                .folder_slots
                .entry(Self::folder_key(user, mailbox))
                .or_default();
            apply(&mut slot)
        }
    }

    /// Zero-clone shared cache lookup for hot IMAP paths (`IDLE`, `FETCH`, `SELECT`).
    ///
    /// Within `MTIME_RECHECK_INTERVAL` (500 ms), serves directly from memory with **zero `stat()`
    /// syscalls** (Dovecot `maildir_stat_dirs=no` fast path). Once the interval elapses, re-checks
    /// directory mtimes on disk (or triggers a clean `uidlist.sync()` if incremental updates skipped
    /// `stat(new)`), ensuring external out-of-process writers are detected promptly.
    pub async fn get_if_fresh_shared(
        &self,
        user: &str,
        mailbox: &str,
        new_dir: &Path,
        cur_dir: &Path,
    ) -> Option<SharedMailboxListing> {
        let now = Instant::now();
        // Fast zero-syscall check under a single shard read lock.
        enum FastLookup {
            Hit(SharedMailboxListing),
            NeedStat,
            Miss,
        }
        let fast = if Self::is_inbox(mailbox) {
            match self.inbox_slots.get(user) {
                Some(slot) => match slot.cached.as_ref() {
                    Some(c) if c.generation == slot.generation => {
                        if now.duration_since(c.verified_at) < MTIME_RECHECK_INTERVAL {
                            FastLookup::Hit(SharedMailboxListing {
                                messages: c.messages.clone(),
                                uid_next: c.uid_next,
                            })
                        } else if c.mtime_stale {
                            FastLookup::Miss
                        } else {
                            FastLookup::NeedStat
                        }
                    }
                    _ => FastLookup::Miss,
                },
                None => FastLookup::Miss,
            }
        } else {
            match self.folder_slots.get(&Self::folder_key(user, mailbox)) {
                Some(slot) => match slot.cached.as_ref() {
                    Some(c) if c.generation == slot.generation => {
                        if now.duration_since(c.verified_at) < MTIME_RECHECK_INTERVAL {
                            FastLookup::Hit(SharedMailboxListing {
                                messages: c.messages.clone(),
                                uid_next: c.uid_next,
                            })
                        } else if c.mtime_stale {
                            FastLookup::Miss
                        } else {
                            FastLookup::NeedStat
                        }
                    }
                    _ => FastLookup::Miss,
                },
                None => FastLookup::Miss,
            }
        };

        match fast {
            FastLookup::Hit(listing) => return Some(listing),
            FastLookup::Miss => return None,
            FastLookup::NeedStat => {}
        }

        // Stat directories before acquiring the shard lock (never hold shard across I/O).
        let new_mtime = DirMtime::from_std_path(new_dir);
        let cur_mtime = DirMtime::from_std_path(cur_dir);

        let check = |slot: &mut MailboxSlot| -> Option<SharedMailboxListing> {
            let cached = slot.cached.as_mut()?;
            if cached.mtime_stale {
                return None;
            }
            let new_ok = cached.new_mtime == new_mtime
                || match (cached.new_mtime, new_mtime) {
                    (Some(cur), Some(disk)) if cur >= disk => true,
                    (Some(cur), Some(disk)) if slot.in_flight_mutations > 0 && disk >= cur => true,
                    _ => false,
                };
            if cached.generation == slot.generation && new_ok && cached.cur_mtime == cur_mtime {
                cached.verified_at = now;
                Some(SharedMailboxListing {
                    messages: cached.messages.clone(),
                    uid_next: cached.uid_next,
                })
            } else {
                None
            }
        };

        if Self::is_inbox(mailbox) {
            let mut slot = self.inbox_slots.get_mut(user)?;
            check(&mut slot)
        } else {
            let mut slot = self
                .folder_slots
                .get_mut(&Self::folder_key(user, mailbox))?;
            check(&mut slot)
        }
    }

    pub async fn get_if_fresh(
        &self,
        user: &str,
        mailbox: &str,
        new_dir: &Path,
        cur_dir: &Path,
    ) -> Option<MailboxListing> {
        let shared = self
            .get_if_fresh_shared(user, mailbox, new_dir, cur_dir)
            .await?;
        Some(MailboxListing {
            messages: shared.messages.iter().cloned().collect(),
            uid_next: shared.uid_next,
        })
    }

    /// Cache `listing` only if `expected_generation` is still the live generation for this
    /// mailbox. Callers snapshot the generation *before* a slow `uidlist::sync` so a concurrent
    /// delivery's invalidate discards the incomplete listing.
    pub(crate) fn store_shared(
        &self,
        user: &str,
        mailbox: &str,
        expected_generation: u64,
        new_mtime: Option<DirMtime>,
        cur_mtime: Option<DirMtime>,
        listing: SharedMailboxListing,
    ) {
        let apply = |slot: &mut MailboxSlot| {
            if slot.generation != expected_generation {
                return;
            }
            slot.cached = Some(CachedListing {
                generation: expected_generation,
                new_mtime,
                cur_mtime,
                verified_at: Instant::now(),
                mtime_stale: false,
                messages: listing.messages,
                uid_next: listing.uid_next,
            });
        };

        if Self::is_inbox(mailbox) {
            let mut slot = self.inbox_slots.entry(user.to_string()).or_default();
            apply(&mut slot);
        } else {
            let mut slot = self
                .folder_slots
                .entry(Self::folder_key(user, mailbox))
                .or_default();
            apply(&mut slot);
        }
    }

    #[cfg(test)]
    pub(crate) fn store(
        &self,
        user: &str,
        mailbox: &str,
        expected_generation: u64,
        new_mtime: Option<DirMtime>,
        cur_mtime: Option<DirMtime>,
        listing: MailboxListing,
    ) {
        self.store_shared(
            user,
            mailbox,
            expected_generation,
            new_mtime,
            cur_mtime,
            SharedMailboxListing {
                messages: MailboxMessages::from_vec(listing.messages),
                uid_next: listing.uid_next,
            },
        );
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

        cache.invalidate("u@test", "INBOX");
        assert_ne!(cache.generation("u@test", "INBOX"), gen_before);

        cache.store(
            "u@test",
            "INBOX",
            gen_before,
            new_mtime,
            cur_mtime,
            listed(vec![sample_msg("stale-only")], 2),
        );
        assert!(
            !cache.has_cached("u@test", "INBOX"),
            "store with stale generation must not insert"
        );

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

    /// `get_if_fresh` must not hold a DashMap shard guard across `.await`.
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
        assert!(!cache.has_cached("u@test", "INBOX"));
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

        cache.record_delivered("u@test", "INBOX", epoch_before_delete, m_new, m_new, msg, 2);

        assert!(
            cache
                .get_if_fresh("u@test", "INBOX", &new_dir, &cur_dir)
                .await
                .is_none(),
            "stale record_delivered must invalidate instead of re-inserting deleted msg"
        );
    }

    /// Concurrent overlapping deliveries from multiple senders must keep the cache hot
    /// instead of evicting the mailbox into a readdir storm.
    #[tokio::test]
    async fn concurrent_deliveries_keep_listing_cache_hot() {
        let cache = MaildirListCache::default();
        let t0 = Some(DirMtime {
            secs: 100,
            nanos: 1,
        });
        let t1 = Some(DirMtime {
            secs: 100,
            nanos: 2,
        });
        let t2 = Some(DirMtime {
            secs: 100,
            nanos: 3,
        });
        let cur = Some(DirMtime {
            secs: 100,
            nanos: 0,
        });
        let gen = cache.generation("u@test", "INBOX");
        cache.store("u@test", "INBOX", gen, t0, cur, listed(vec![], 1));

        // Both senders snapshot before either links.
        let snap_a = cache.snapshot_for_delivery("u@test", "INBOX");
        let snap_b = cache.snapshot_for_delivery("u@test", "INBOX");

        let mut m1 = sample_msg("m1");
        m1.uid = 1;
        let mut m2 = sample_msg("m2");
        m2.uid = 2;

        cache.record_delivered_snap("u@test", "INBOX", snap_a, t0, t1, m1, 2);
        cache.record_delivered_snap("u@test", "INBOX", snap_b, t0, t2, m2, 3);

        assert!(cache.has_cached("u@test", "INBOX"));
        let slot = cache.inbox_slots.get("u@test").unwrap();
        let entry = slot.cached.as_ref().unwrap();
        assert_eq!(entry.messages.len(), 2);
        assert_eq!(entry.new_mtime, t2);
        assert_eq!(entry.uid_next, 3);
    }

    /// Overlapping delivery of M3 and deletion of M1 must preserve the warm cache (no readdir
    /// storm), while a late callback for an already-deleted message must invalidate instead of
    /// resurrecting it.
    #[tokio::test]
    async fn concurrent_deliver_and_delete_preserves_cache_and_blocks_resurrection() {
        let cache = MaildirListCache::default();
        let t0 = Some(DirMtime {
            secs: 200,
            nanos: 1,
        });
        let t1 = Some(DirMtime {
            secs: 200,
            nanos: 2,
        });
        let t2 = Some(DirMtime {
            secs: 200,
            nanos: 3,
        });
        let cur = Some(DirMtime {
            secs: 200,
            nanos: 0,
        });
        let gen = cache.generation("u@test", "INBOX");

        let mut m1 = sample_msg("m1");
        m1.uid = 1;
        let mut m2 = sample_msg("m2");
        m2.uid = 2;
        cache.store("u@test", "INBOX", gen, t0, cur, listed(vec![m1, m2], 3));

        // Delivery of m3 snapshots before m1 is deleted.
        let deliver_snap = cache.snapshot_for_delivery("u@test", "INBOX");
        let del_snap = cache.snapshot_for_delivery("u@test", "INBOX");
        let after_del = cache
            .record_deleted_snap("u@test", "INBOX", del_snap, true, t0, cur, t1, cur, &["m1"])
            .expect("delete of m1 must keep cache warm");
        assert_eq!(after_del.messages.len(), 1);
        assert_eq!(after_del.messages[0].base_id, "m2");

        // Now m3 finishes committing — cache stays warm with [m2, m3].
        let mut m3 = sample_msg("m3");
        m3.uid = 3;
        cache.record_delivered_snap("u@test", "INBOX", deliver_snap, t0, t2, m3, 4);
        assert!(cache.has_cached("u@test", "INBOX"));
        {
            let slot = cache.inbox_slots.get("u@test").unwrap();
            let entry = slot.cached.as_ref().unwrap();
            let ids: Vec<&str> = entry.messages.iter().map(|m| m.base_id.as_str()).collect();
            assert_eq!(ids, vec!["m2", "m3"]);
            assert_eq!(entry.uid_next, 4);
        }

        // Now test the resurrection guard: snapshot for m4, delete m4 first, then deliver m4.
        let stale_snap = cache.snapshot_for_delivery("u@test", "INBOX");
        let del_m4_snap = cache.snapshot_for_delivery("u@test", "INBOX");
        let _ = cache.record_deleted_snap(
            "u@test",
            "INBOX",
            del_m4_snap,
            true,
            t2,
            cur,
            t2,
            cur,
            &["m4"],
        );
        let mut m4 = sample_msg("m4");
        m4.uid = 4;
        cache.record_delivered_snap("u@test", "INBOX", stale_snap, t2, t2, m4, 5);
        assert!(
            !cache.has_cached("u@test", "INBOX"),
            "late delivery for a recently deleted base_id must invalidate cache"
        );
    }

    /// Two-tier `MailboxMessages` preserves order, O(log M) binary search, and compaction across
    /// a 100-message backlog plus >32 tail appends and mixed base/tail deletes.
    #[test]
    fn two_tier_mailbox_messages_append_delete_and_binary_search() {
        let mut initial = Vec::with_capacity(100);
        for uid in 1..=100u32 {
            let mut m = sample_msg(&format!("b-{uid}"));
            m.uid = uid;
            initial.push(m);
        }
        let mut msgs = MailboxMessages::from_vec(initial);
        assert_eq!(msgs.len(), 100);

        // Append 35 messages (crosses TAIL_COMPACT_THRESHOLD = 32 once, leaving 3 in tail).
        for uid in 101..=135u32 {
            let mut m = sample_msg(&format!("t-{uid}"));
            m.uid = uid;
            msgs.push_ordered(m);
        }
        assert_eq!(msgs.len(), 135);
        assert_eq!(msgs.partition_point_uid(1), 0);
        assert_eq!(msgs.partition_point_uid(100), 99);
        assert_eq!(msgs.partition_point_uid(101), 100);
        assert_eq!(msgs.partition_point_uid(135), 134);
        assert_eq!(msgs.partition_point_uid(136), 135);

        // Delete one from tail and one from base.
        msgs.remove_by_base_ids(&["t-134"]);
        msgs.remove_by_base_ids(&["b-50"]);
        assert_eq!(msgs.len(), 133);
        assert_eq!(msgs.get(49).unwrap().uid, 51);
        assert_eq!(msgs.last().unwrap().uid, 135);
        assert_eq!(msgs.partition_point_uid(50), 49);
        assert_eq!(msgs.partition_point_uid(134), 132);
    }
}
