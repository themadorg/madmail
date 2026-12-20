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

//! Strictly bounded, sharded in-memory shared body cache for hot fan-out deliveries.
//!
//! When a group message is delivered to `K` local recipients, all `K` maildir copies share one
//! immutable payload. Caching a single `Arc<[u8]>` in a per-user sharded `DashMap` lets all `K`
//! IMAP `IDLE -> FETCH BODY.PEEK[]` clients stream the payload with zero disk reads, zero heap
//! allocations on lookup/remove, and zero global lock contention, while counting the payload's
//! byte budget only once. Each recipient's `STORE \Deleted` decrements an atomic refcount in O(1),
//! immediately reclaiming the payload's byte budget as soon as the last online recipient deletes
//! its copy (avoiding the prior O(K^2) `Vec::retain` under a global mutex).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dashmap::DashMap;

/// Default memory cap across all unique cached message bodies (64 MiB).
const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Individual payloads larger than 4 MiB bypass the cache to avoid thrashing hot traffic.
const MAX_SINGLE_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
struct CachedPayload {
    id: u64,
    bytes: Arc<[u8]>,
    live_refs: AtomicUsize,
    reclaimed: AtomicBool,
}

impl CachedPayload {
    /// Decrement one live reference; returns `Some(byte_len)` if this caller reclaimed the payload.
    fn release_one(&self) -> Option<usize> {
        if self.live_refs.fetch_sub(1, Ordering::AcqRel) == 1
            && !self.reclaimed.swap(true, Ordering::AcqRel)
        {
            return Some(self.bytes.len());
        }
        None
    }

    /// Force-reclaim during capacity eviction; returns `Some(byte_len)` if not already reclaimed.
    fn force_reclaim(&self) -> Option<usize> {
        if !self.reclaimed.swap(true, Ordering::AcqRel) {
            return Some(self.bytes.len());
        }
        None
    }

    fn is_reclaimed(&self) -> bool {
        self.reclaimed.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
struct EvictionEntry {
    payload: Arc<CachedPayload>,
    keys: Vec<(String, String)>,
}

/// Sharded, strictly bounded fan-out body cache storing shared `Arc<[u8]>` payloads.
#[derive(Debug)]
pub struct BodyCache {
    max_bytes: usize,
    total_bytes: AtomicUsize,
    next_id: AtomicU64,
    /// Per-user shard map: `user -> (base_id -> shared payload)`.
    /// Borrowed `&str` lookups on both levels avoid allocating `String`s on hot IMAP paths.
    by_user: DashMap<String, HashMap<String, Arc<CachedPayload>>>,
    /// FIFO eviction queue; only touched during `insert_shared` (never on IMAP `get`/`remove`).
    eviction: Mutex<VecDeque<EvictionEntry>>,
}

impl Default for BodyCache {
    fn default() -> Self {
        Self::with_max_bytes(DEFAULT_MAX_BYTES)
    }
}

impl BodyCache {
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            total_bytes: AtomicUsize::new(0),
            next_id: AtomicU64::new(1),
            by_user: DashMap::new(),
            eviction: Mutex::new(VecDeque::new()),
        }
    }

    fn sub_bytes(&self, n: usize) {
        let mut cur = self.total_bytes.load(Ordering::Acquire);
        loop {
            let next = cur.saturating_sub(n);
            match self.total_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    fn evict_entry_keys(&self, entry: EvictionEntry) {
        if let Some(freed) = entry.payload.force_reclaim() {
            self.sub_bytes(freed);
        }
        let target_id = entry.payload.id;
        for (user, base_id) in entry.keys {
            let mut drop_user = false;
            if let Some(mut map) = self.by_user.get_mut(&user) {
                if map.get(&base_id).is_some_and(|cur| cur.id == target_id) {
                    map.remove(&base_id);
                }
                drop_user = map.is_empty();
            }
            if drop_user {
                self.by_user.remove_if(&user, |_, m| m.is_empty());
            }
        }
    }

    /// Insert one shared `Arc<[u8]>` under all delivered `(user, base_id)` keys.
    /// Counts `bytes.len()` once toward the byte budget regardless of recipient count.
    pub fn insert_shared(&self, keys: &[(String, String)], bytes: Arc<[u8]>) {
        let len = bytes.len();
        if keys.is_empty() || len == 0 || len > MAX_SINGLE_BODY_BYTES || len > self.max_bytes {
            return;
        }

        // Prune already-reclaimed entries from the front and evict oldest live entries until
        // the incoming payload fits within `max_bytes`.
        let mut to_evict = Vec::new();
        {
            let Ok(mut q) = self.eviction.lock() else {
                return;
            };
            while q.front().is_some_and(|e| e.payload.is_reclaimed()) {
                q.pop_front();
            }
            while self.total_bytes.load(Ordering::Acquire) + len > self.max_bytes {
                let Some(oldest) = q.pop_front() else {
                    break;
                };
                if oldest.payload.is_reclaimed() {
                    continue;
                }
                if let Some(freed) = oldest.payload.force_reclaim() {
                    self.sub_bytes(freed);
                }
                to_evict.push(oldest);
            }
        }
        for entry in to_evict {
            self.evict_entry_keys(entry);
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // Reserve `keys.len() + 1` refs (extra +1 sentinel prevents a concurrent `remove` from
        // reclaiming before `insert_shared` finishes and registers the byte budget).
        let payload = Arc::new(CachedPayload {
            id,
            bytes,
            live_refs: AtomicUsize::new(keys.len() + 1),
            reclaimed: AtomicBool::new(false),
        });
        self.total_bytes.fetch_add(len, Ordering::AcqRel);

        let mut owned_keys = Vec::with_capacity(keys.len());
        for (user, base_id) in keys {
            let replaced = {
                let mut map = self.by_user.entry(user.clone()).or_default();
                map.insert(base_id.clone(), Arc::clone(&payload))
            };
            if let Some(prev) = replaced {
                if let Some(freed) = prev.release_one() {
                    self.sub_bytes(freed);
                }
                if prev.id == id {
                    continue;
                }
            }
            owned_keys.push((user.clone(), base_id.clone()));
        }

        // Release the +1 sentinel; if all recipients already removed their keys concurrently,
        // this reclaims the byte budget immediately.
        if let Some(freed) = payload.release_one() {
            self.sub_bytes(freed);
            return;
        }

        if let Ok(mut q) = self.eviction.lock() {
            q.push_back(EvictionEntry {
                payload,
                keys: owned_keys,
            });
        }
    }

    /// Look up a cached body by `(user, base_id)` with zero data copy, zero heap allocations,
    /// and zero global lock contention.
    pub fn get(&self, user: &str, base_id: &str) -> Option<Arc<[u8]>> {
        let map = self.by_user.get(user)?;
        let slot = map.get(base_id)?;
        Some(Arc::clone(&slot.bytes))
    }

    /// Remove a recipient's reference in O(1) (e.g. after IMAP `STORE \Deleted`).
    /// When the last recipient removes its reference, the shared payload's budget is freed immediately.
    pub fn remove(&self, user: &str, base_id: &str) {
        self.remove_many(user, &[base_id]);
    }

    /// Remove multiple `(user, base_id)` references for one user in one DashMap shard lock.
    pub fn remove_many(&self, user: &str, base_ids: &[&str]) {
        if base_ids.is_empty() {
            return;
        }
        let mut removed_slots = Vec::with_capacity(base_ids.len());
        let mut drop_user = false;
        if let Some(mut map) = self.by_user.get_mut(user) {
            for base_id in base_ids {
                if let Some(slot) = map.remove(*base_id) {
                    removed_slots.push(slot);
                }
            }
            drop_user = map.is_empty();
        }
        if drop_user {
            self.by_user.remove_if(user, |_, m| m.is_empty());
        }
        for slot in removed_slots {
            if let Some(freed) = slot.release_one() {
                self.sub_bytes(freed);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_fanout_counts_bytes_once_and_reclaims_on_last_delete() {
        let cache = BodyCache::with_max_bytes(1024);
        let body: Arc<[u8]> = Arc::from(vec![b'x'; 256]);
        let keys: Vec<(String, String)> = (0..10)
            .map(|i| (format!("u{i}@test"), format!("m-{i}")))
            .collect();
        cache.insert_shared(&keys, Arc::clone(&body));

        assert_eq!(cache.total_bytes(), 256);
        for (u, m) in &keys {
            let hit = cache.get(u, m).expect("shared hit");
            assert!(Arc::ptr_eq(&hit, &body));
        }

        for (u, m) in &keys[..9] {
            cache.remove(u, m);
            assert_eq!(cache.total_bytes(), 256);
        }
        cache.remove(&keys[9].0, &keys[9].1);
        assert_eq!(cache.total_bytes(), 0);
    }

    #[test]
    fn evicts_oldest_payload_when_budget_exceeded() {
        let cache = BodyCache::with_max_bytes(512);
        cache.insert_shared(
            &[
                ("a@test".into(), "m1".into()),
                ("b@test".into(), "m2".into()),
            ],
            Arc::from(vec![1u8; 300]),
        );
        cache.insert_shared(&[("c@test".into(), "m3".into())], Arc::from(vec![2u8; 300]));
        assert!(cache.get("a@test", "m1").is_none());
        assert!(cache.get("b@test", "m2").is_none());
        assert!(cache.get("c@test", "m3").is_some());
        assert_eq!(cache.total_bytes(), 300);
    }

    #[test]
    fn eviction_queue_reclaims_dead_entries_without_unbounded_growth() {
        let cache = BodyCache::with_max_bytes(1024);
        for i in 0..200 {
            let key = ("u@test".to_string(), format!("m-{i}"));
            cache.insert_shared(std::slice::from_ref(&key), Arc::from(vec![b'a'; 64]));
            cache.remove(&key.0, &key.1);
        }
        assert_eq!(cache.total_bytes(), 0);
        // After inserting one more, front dead entries are pruned.
        cache.insert_shared(
            &[("u@test".into(), "final".into())],
            Arc::from(vec![b'b'; 64]),
        );
        assert_eq!(cache.eviction.lock().unwrap().len(), 1);
    }

    #[test]
    fn concurrent_insert_get_remove_reclaims_exact_budget() {
        let cache = Arc::new(BodyCache::with_max_bytes(4 * 1024 * 1024));
        let mut threads = Vec::new();
        for t in 0..8usize {
            let c = Arc::clone(&cache);
            threads.push(std::thread::spawn(move || {
                for seq in 0..50usize {
                    let body: Arc<[u8]> = Arc::from(vec![t as u8; 512]);
                    let keys: Vec<(String, String)> = (0..16)
                        .map(|u| (format!("u{u}@test"), format!("t{t}-m{seq}-{u}")))
                        .collect();
                    c.insert_shared(&keys, Arc::clone(&body));
                    for (u, m) in &keys {
                        if let Some(hit) = c.get(u, m) {
                            assert_eq!(hit.len(), 512);
                        }
                    }
                    for (u, m) in &keys {
                        c.remove(u, m);
                    }
                }
            }));
        }
        for th in threads {
            th.join().unwrap();
        }
        assert_eq!(cache.total_bytes(), 0);
    }
}
