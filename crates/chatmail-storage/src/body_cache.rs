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

//! Strictly bounded in-memory shared body cache for hot fan-out deliveries.
//!
//! When a group message is delivered to `K` local recipients, all `K` maildir copies share one
//! immutable payload. Caching a single `Arc<[u8]>` keyed by each recipient's `(user, base_id)`
//! lets all `K` IMAP `IDLE -> FETCH BODY.PEEK[]` clients stream the payload with zero disk reads
//! and zero per-recipient heap copies, while counting the payload's byte budget only once.
//! Recipients evict their key on `STORE \Deleted`, reclaiming the memory as soon as the last
//! online recipient fetches and deletes its copy.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// Default memory cap across all unique cached message bodies (16 MiB).
const DEFAULT_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Individual payloads larger than 4 MiB bypass the cache to avoid thrashing hot traffic.
const MAX_SINGLE_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
struct CachedPayload {
    bytes: Arc<[u8]>,
    keys: Vec<(String, String)>,
}

#[derive(Debug)]
struct BodyCacheInner {
    max_bytes: usize,
    total_bytes: usize,
    next_id: u64,
    by_key: HashMap<(String, String), u64>,
    payloads: HashMap<u64, CachedPayload>,
    order: VecDeque<u64>,
}

impl BodyCacheInner {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            total_bytes: 0,
            next_id: 1,
            by_key: HashMap::new(),
            payloads: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn evict_payload(&mut self, id: u64) {
        if let Some(payload) = self.payloads.remove(&id) {
            self.total_bytes = self.total_bytes.saturating_sub(payload.bytes.len());
            for key in payload.keys {
                if self.by_key.get(&key) == Some(&id) {
                    self.by_key.remove(&key);
                }
            }
        }
    }

    fn evict_until_fits(&mut self, incoming: usize) {
        while self.total_bytes + incoming > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.evict_payload(oldest);
        }
    }
}

/// Thread-safe, strictly bounded fan-out body cache storing shared `Arc<[u8]>` payloads.
#[derive(Debug)]
pub struct BodyCache {
    inner: Mutex<BodyCacheInner>,
}

impl Default for BodyCache {
    fn default() -> Self {
        Self::with_max_bytes(DEFAULT_MAX_BYTES)
    }
}

impl BodyCache {
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(BodyCacheInner::new(max_bytes)),
        }
    }

    /// Insert one shared `Arc<[u8]>` under all delivered `(user, base_id)` keys.
    /// Counts `bytes.len()` once toward the byte budget regardless of recipient count.
    pub fn insert_shared(&self, keys: &[(String, String)], bytes: Arc<[u8]>) {
        if keys.is_empty() || bytes.is_empty() || bytes.len() > MAX_SINGLE_BODY_BYTES {
            return;
        }
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if bytes.len() > inner.max_bytes {
            return;
        }
        inner.evict_until_fits(bytes.len());

        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1).max(1);
        let len = bytes.len();
        let mut owned_keys = Vec::with_capacity(keys.len());
        for (user, base_id) in keys {
            let key = (user.clone(), base_id.clone());
            if let Some(prev_id) = inner.by_key.insert(key.clone(), id) {
                if let Some(prev) = inner.payloads.get_mut(&prev_id) {
                    prev.keys.retain(|k| k != &key);
                    if prev.keys.is_empty() {
                        inner.evict_payload(prev_id);
                    }
                }
            }
            owned_keys.push(key);
        }
        inner.payloads.insert(
            id,
            CachedPayload {
                bytes,
                keys: owned_keys,
            },
        );
        inner.order.push_back(id);
        inner.total_bytes += len;
    }

    /// Look up a cached body by `(user, base_id)` with zero data copy.
    pub fn get(&self, user: &str, base_id: &str) -> Option<Arc<[u8]>> {
        let inner = self.inner.lock().ok()?;
        let id = *inner.by_key.get(&(user.to_string(), base_id.to_string()))?;
        inner.payloads.get(&id).map(|p| Arc::clone(&p.bytes))
    }

    /// Remove a recipient's reference (e.g. after IMAP `STORE \Deleted`).
    /// When the last recipient removes its reference, the shared payload is freed immediately.
    pub fn remove(&self, user: &str, base_id: &str) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let key = (user.to_string(), base_id.to_string());
        let Some(id) = inner.by_key.remove(&key) else {
            return;
        };
        let should_drop = if let Some(payload) = inner.payloads.get_mut(&id) {
            payload.keys.retain(|k| k != &key);
            payload.keys.is_empty()
        } else {
            false
        };
        if should_drop {
            inner.evict_payload(id);
        }
    }

    /// Remove multiple `(user, base_id)` references for one user in a single lock acquisition.
    pub fn remove_many(&self, user: &str, base_ids: &[&str]) {
        if base_ids.is_empty() {
            return;
        }
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        for base_id in base_ids {
            let key = (user.to_string(), (*base_id).to_string());
            let Some(id) = inner.by_key.remove(&key) else {
                continue;
            };
            let should_drop = if let Some(payload) = inner.payloads.get_mut(&id) {
                payload.keys.retain(|k| k != &key);
                payload.keys.is_empty()
            } else {
                false
            };
            if should_drop {
                inner.evict_payload(id);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.inner.lock().map(|g| g.total_bytes).unwrap_or(0)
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
}
