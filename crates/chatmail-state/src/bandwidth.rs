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

//! In-memory network byte counters (TDD 22-bandwidth-monitoring).
//!
//! The hot path only adds to memory. The state flusher writes what was counted since the
//! last flush every 30 s, so nothing has to be loaded at boot.

use std::sync::Arc;

use chatmail_db::{BandwidthCategory, BandwidthDelta, ByteCount, DbPool};
use chatmail_types::Result;
use dashmap::DashMap;

use crate::auth::AuthCache;

type Counts = [ByteCount; BandwidthCategory::COUNT];

#[derive(Debug, Default)]
pub struct BandwidthTracker {
    site: std::sync::Mutex<Counts>,
    users: DashMap<String, Counts>,
    /// Held from draining the counters until the write finished, so whoever flushes next
    /// finds the earlier bytes in the database.
    flushing: tokio::sync::Mutex<()>,
}

impl BandwidthTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Count bytes for the site and, when the traffic belongs to one account, for `user`.
    ///
    /// Pass `user` only for authenticated or otherwise verified accounts: a name taken from
    /// unauthenticated input would let a remote peer grow the map.
    pub fn record(&self, user: Option<&str>, category: BandwidthCategory, bytes: ByteCount) {
        if bytes.is_zero() {
            return;
        }
        self.site.lock().unwrap_or_else(|e| e.into_inner())[category as usize].add(bytes);
        let Some(user) = user else { return };
        if let Some(mut counts) = self.users.get_mut(user) {
            counts[category as usize].add(bytes);
            return;
        }
        self.users.entry(user.to_string()).or_default()[category as usize].add(bytes);
    }

    pub fn record_in(&self, user: Option<&str>, category: BandwidthCategory, bytes_in: u64) {
        self.record(
            user,
            category,
            ByteCount {
                bytes_in,
                bytes_out: 0,
            },
        );
    }

    pub fn record_out(&self, user: Option<&str>, category: BandwidthCategory, bytes_out: u64) {
        self.record(
            user,
            category,
            ByteCount {
                bytes_in: 0,
                bytes_out,
            },
        );
    }

    /// Site bytes counted since the last flush.
    pub fn pending_site(&self, category: BandwidthCategory) -> ByteCount {
        self.site.lock().unwrap_or_else(|e| e.into_inner())[category as usize]
    }

    /// Bytes counted for `user` since the last flush.
    pub fn pending_user(&self, user: &str, category: BandwidthCategory) -> ByteCount {
        self.users
            .get(user)
            .map(|counts| counts[category as usize])
            .unwrap_or_default()
    }

    /// Take everything counted since the last call.
    fn drain(&self) -> BandwidthDelta {
        let site = std::mem::take(&mut *self.site.lock().unwrap_or_else(|e| e.into_inner()));
        let names: Vec<String> = self.users.iter().map(|e| e.key().clone()).collect();
        let mut delta = BandwidthDelta {
            site: non_zero(site).collect(),
            users: Vec::new(),
        };
        for name in names {
            // Bytes recorded after this removal start a new entry for the next flush.
            if let Some((name, counts)) = self.users.remove(&name) {
                delta
                    .users
                    .extend(non_zero(counts).map(|(c, n)| (name.clone(), c, n)));
            }
        }
        delta
    }

    fn restore(&self, delta: BandwidthDelta) {
        {
            let mut site = self.site.lock().unwrap_or_else(|e| e.into_inner());
            for (category, bytes) in delta.site {
                site[category as usize].add(bytes);
            }
        }
        for (user, category, bytes) in delta.users {
            self.users.entry(user).or_default()[category as usize].add(bytes);
        }
    }
}

fn non_zero(counts: Counts) -> impl Iterator<Item = (BandwidthCategory, ByteCount)> {
    BandwidthCategory::ALL
        .into_iter()
        .map(move |c| (c, counts[c as usize]))
        .filter(|(_, n)| !n.is_zero())
}

/// Adds up the bytes sent for one response and records them when dropped, so bytes already
/// on the wire are counted even if the client disconnects midway.
pub struct SentBytes {
    tracker: Arc<BandwidthTracker>,
    user: String,
    category: BandwidthCategory,
    bytes_out: u64,
}

impl SentBytes {
    pub fn new(tracker: &Arc<BandwidthTracker>, user: &str, category: BandwidthCategory) -> Self {
        Self {
            tracker: Arc::clone(tracker),
            user: user.to_string(),
            category,
            bytes_out: 0,
        }
    }

    pub fn add(&mut self, n: usize) {
        self.bytes_out = self.bytes_out.saturating_add(n as u64);
    }
}

impl Drop for SentBytes {
    fn drop(&mut self) {
        self.tracker
            .record_out(Some(&self.user), self.category, self.bytes_out);
    }
}

/// Write the bytes counted since the last flush to the day and month containing `now`.
///
/// Accounts that no longer exist are skipped, so a flush cannot bring back the totals of an
/// account deleted since the last one. If the write fails, the bytes stay counted in memory.
pub async fn flush_bandwidth(
    pool: &DbPool,
    tracker: &BandwidthTracker,
    auth: &AuthCache,
    now: i64,
) -> Result<()> {
    let _flushing = tracker.flushing.lock().await;
    let mut delta = tracker.drain();
    delta.users.retain(|(user, _, _)| auth.user_exists(user));
    if delta == BandwidthDelta::default() {
        return Ok(());
    }
    if let Err(e) = chatmail_db::add_bandwidth(pool, &delta, now).await {
        tracker.restore(delta);
        return Err(e);
    }
    Ok(())
}

/// Remove the totals of an account that was just deleted.
///
/// Call this after removing the account from `auth`: a flush that still saw the account
/// finishes first, and later ones skip it.
pub async fn forget_user_bandwidth(
    pool: &DbPool,
    tracker: &BandwidthTracker,
    user: &str,
) -> Result<()> {
    let _flushing = tracker.flushing.lock().await;
    tracker.users.remove(user);
    chatmail_db::delete_user_bandwidth(pool, user).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatmail_db::{db_execute, init_memory_db, list_site_bandwidth, list_user_bandwidth};
    use BandwidthCategory::*;

    /// 2027-01-15 08:00:00 UTC.
    const NOW: i64 = 1_800_000_000;

    fn auth_with(user: &str) -> AuthCache {
        let auth = AuthCache::new();
        auth.insert(user, "hash");
        auth
    }

    async fn stored(pool: &DbPool) -> (u64, Vec<(String, u64)>) {
        let site = list_site_bandwidth(pool, "").await.unwrap();
        let users = list_user_bandwidth(pool, "2027-01", None, 10)
            .await
            .unwrap();
        (
            site.iter().map(|r| r.bytes.bytes_out).sum(),
            users
                .into_iter()
                .map(|u| (u.username, u.total.bytes_out))
                .collect(),
        )
    }

    #[tokio::test]
    async fn flush_writes_each_byte_once() {
        let pool = init_memory_db().await.unwrap();
        let auth = auth_with("a@test");
        let tracker = BandwidthTracker::new();
        tracker.record_out(Some("a@test"), Imap, 100);
        tracker.record_out(None, Federation, 7);
        for _ in 0..2 {
            flush_bandwidth(&pool, &tracker, &auth, NOW).await.unwrap();
        }
        assert_eq!(stored(&pool).await, (107, vec![("a@test".into(), 100)]));
        assert!(tracker.users.is_empty(), "idle accounts use no memory");

        tracker.record_out(Some("a@test"), Imap, 1);
        flush_bandwidth(&pool, &tracker, &auth, NOW).await.unwrap();
        assert_eq!(stored(&pool).await, (108, vec![("a@test".into(), 101)]));
    }

    #[tokio::test]
    async fn failed_flush_keeps_the_bytes() {
        let pool = init_memory_db().await.unwrap();
        let auth = auth_with("a@test");
        let tracker = BandwidthTracker::new();
        tracker.record_out(Some("a@test"), Imap, 100);
        db_execute!(
            &pool,
            "ALTER TABLE bandwidth_user_monthly RENAME TO bandwidth_away"
        )
        .unwrap();
        assert!(flush_bandwidth(&pool, &tracker, &auth, NOW).await.is_err());
        assert!(
            list_site_bandwidth(&pool, "").await.unwrap().is_empty(),
            "a failed flush writes nothing, or the retry would count the site twice"
        );
        db_execute!(
            &pool,
            "ALTER TABLE bandwidth_away RENAME TO bandwidth_user_monthly"
        )
        .unwrap();
        tracker.record_out(Some("a@test"), Imap, 5);
        flush_bandwidth(&pool, &tracker, &auth, NOW).await.unwrap();
        assert_eq!(stored(&pool).await, (105, vec![("a@test".into(), 105)]));
    }

    #[tokio::test]
    async fn flush_skips_accounts_deleted_since_the_last_one() {
        let pool = init_memory_db().await.unwrap();
        let auth = auth_with("a@test");
        let tracker = BandwidthTracker::new();
        tracker.record_out(Some("a@test"), Imap, 100);
        auth.remove("a@test");
        flush_bandwidth(&pool, &tracker, &auth, NOW).await.unwrap();
        assert_eq!(stored(&pool).await, (100, vec![]));
    }

    /// A flush or deletion that starts while another flush is writing sees its result.
    #[tokio::test]
    async fn flush_and_forget_wait_for_a_running_flush() {
        let pool = init_memory_db().await.unwrap();
        let auth = Arc::new(auth_with("a@test"));
        let tracker = Arc::new(BandwidthTracker::new());
        tracker.record_out(Some("a@test"), Imap, 100);

        // A flush that has drained the counters and checked the account, but not written yet.
        let running = tracker.flushing.lock().await;
        let delta = tracker.drain();
        auth.remove("a@test");
        let (p, t, a) = (pool.clone(), Arc::clone(&tracker), Arc::clone(&auth));
        let flush = tokio::spawn(async move { flush_bandwidth(&p, &t, &a, NOW).await });
        let (p, t) = (pool.clone(), Arc::clone(&tracker));
        let forget = tokio::spawn(async move { forget_user_bandwidth(&p, &t, "a@test").await });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!flush.is_finished() && !forget.is_finished());

        chatmail_db::add_bandwidth(&pool, &delta, NOW)
            .await
            .unwrap();
        drop(running);
        flush.await.unwrap().unwrap();
        forget.await.unwrap().unwrap();
        assert_eq!(stored(&pool).await, (100, vec![]));
    }

    #[test]
    fn sent_bytes_are_recorded_on_drop() {
        let tracker = Arc::new(BandwidthTracker::new());
        let mut sent = SentBytes::new(&tracker, "a@test", Imap);
        sent.add(3);
        sent.add(4);
        assert!(tracker.users.is_empty());
        drop(sent);
        assert_eq!(tracker.pending_user("a@test", Imap).bytes_out, 7);
    }
}
