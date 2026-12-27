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
//! Final outbound federation failures, counted per peer domain, reason code and hour.
//!
//! Only the recipient domain, a fixed reason code, the hour and a count are stored: no
//! addresses, message ids or error text, so the table stays within the No-Log policy.
//! The sender still gets the full reason in their delivery report.

use crate::pool::DbPool;
use chatmail_types::{wrap_ip_domain, Result};

/// Why an outbound federation delivery finally failed. Stored as [`Self::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FederationFailureReason {
    /// Refused by this server's accept/reject domain policy.
    FederationPolicy,
    /// The outbound transport policy left no usable path.
    TransportPolicy,
    /// The peer refused the message permanently.
    RemoteRejected,
    /// The recipient address has no domain.
    BadAddress,
    /// Temporary failures until `max_tries` was reached.
    GaveUp,
    /// The message passed `max_delivery_time` in the queue.
    Expired,
}

impl FederationFailureReason {
    pub const ALL: [Self; 6] = [
        Self::FederationPolicy,
        Self::TransportPolicy,
        Self::RemoteRejected,
        Self::BadAddress,
        Self::GaveUp,
        Self::Expired,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FederationPolicy => "federation_policy",
            Self::TransportPolicy => "transport_policy",
            Self::RemoteRejected => "remote_rejected",
            Self::BadAddress => "bad_address",
            Self::GaveUp => "gave_up",
            Self::Expired => "expired",
        }
    }
}

/// Buckets older than this are removed by [`prune_federation_failures`].
pub const FEDERATION_FAILURE_RETENTION_SECS: i64 = 30 * 24 * 3600;

/// Start of the hour that contains `unix`.
pub fn failure_hour(unix: i64) -> i64 {
    unix - unix.rem_euclid(3600)
}

/// Spelling of `domain` in the table and in queries: lower case, no trailing dot, and an
/// IPv4 address in brackets as in recipient addresses.
pub fn failure_domain(domain: &str) -> String {
    wrap_ip_domain(domain.trim().trim_end_matches('.')).to_ascii_lowercase()
}

/// Add `count` failures for `domain` and `reason` to the bucket of the hour containing `now`.
pub async fn record_federation_failures(
    pool: &DbPool,
    domain: &str,
    reason: FederationFailureReason,
    count: i64,
    now: i64,
) -> Result<()> {
    if count <= 0 {
        return Ok(());
    }
    crate::db_execute!(
        pool,
        "INSERT INTO federation_failures (domain, reason, hour, count) VALUES (?, ?, ?, ?) \
         ON CONFLICT(domain, reason, hour) DO UPDATE SET count = federation_failures.count + excluded.count",
        failure_domain(domain),
        reason.as_str(),
        failure_hour(now),
        count
    )
}

/// Remove buckets that ended more than [`FEDERATION_FAILURE_RETENTION_SECS`] before `now`.
pub async fn prune_federation_failures(pool: &DbPool, now: i64) -> Result<()> {
    crate::db_execute!(
        pool,
        "DELETE FROM federation_failures WHERE hour < ?",
        failure_hour(now - FEDERATION_FAILURE_RETENTION_SECS)
    )
}

/// Totals for one domain and reason over the queried window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederationFailureTotal {
    pub domain: String,
    pub reason: String,
    pub count: i64,
    /// Start of the most recent hour with a failure.
    pub last_hour: i64,
}

/// Totals per domain and reason for buckets whose hour overlaps `[since, now]`.
///
/// Counts are kept per hour, so `since` is rounded down to the start of its hour.
/// Results are ordered by count, highest first. `domain` may be an IP address with or
/// without brackets.
pub async fn list_federation_failures(
    pool: &DbPool,
    since: i64,
    domain: Option<&str>,
) -> Result<Vec<FederationFailureTotal>> {
    let since_hour = failure_hour(since);
    let rows: Vec<(String, String, i64, i64)> = match domain {
        Some(d) => crate::db_fetch_all!(
            pool,
            (String, String, i64, i64),
            "SELECT domain, reason, CAST(SUM(count) AS BIGINT), CAST(MAX(hour) AS BIGINT) \
             FROM federation_failures WHERE hour >= ? AND domain = ? \
             GROUP BY domain, reason ORDER BY 3 DESC, domain, reason",
            since_hour,
            failure_domain(d)
        )?,
        None => crate::db_fetch_all!(
            pool,
            (String, String, i64, i64),
            "SELECT domain, reason, CAST(SUM(count) AS BIGINT), CAST(MAX(hour) AS BIGINT) \
             FROM federation_failures WHERE hour >= ? \
             GROUP BY domain, reason ORDER BY 3 DESC, domain, reason",
            since_hour
        )?,
    };
    Ok(rows
        .into_iter()
        .map(
            |(domain, reason, count, last_hour)| FederationFailureTotal {
                domain,
                reason,
                count,
                last_hour,
            },
        )
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_memory_db;
    use FederationFailureReason::*;

    const H: i64 = 3600;
    const NOW: i64 = 1_800_000_000; // an hour boundary plus 0

    #[test]
    fn failure_hour_rounds_down() {
        assert_eq!(failure_hour(NOW), NOW - NOW % H);
        assert_eq!(failure_hour(failure_hour(NOW) + H - 1), failure_hour(NOW));
    }

    #[tokio::test]
    async fn records_sum_per_domain_reason_and_window() {
        let pool = init_memory_db().await.unwrap();
        record_federation_failures(&pool, "Peer.Example", Expired, 2, NOW)
            .await
            .unwrap();
        record_federation_failures(&pool, "peer.example", Expired, 3, NOW + 10)
            .await
            .unwrap();
        record_federation_failures(&pool, "peer.example", GaveUp, 1, NOW - 5 * H)
            .await
            .unwrap();
        record_federation_failures(&pool, "other.example", RemoteRejected, 1, NOW)
            .await
            .unwrap();
        // count <= 0 writes nothing
        record_federation_failures(&pool, "zero.example", Expired, 0, NOW)
            .await
            .unwrap();

        let all = list_federation_failures(&pool, NOW - 24 * H, None)
            .await
            .unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(
            all[0],
            FederationFailureTotal {
                domain: "peer.example".into(),
                reason: "expired".into(),
                count: 5,
                last_hour: failure_hour(NOW),
            }
        );

        let recent = list_federation_failures(&pool, NOW - H, Some("PEER.example."))
            .await
            .unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].reason, "expired");
    }

    #[tokio::test]
    async fn ip_domain_is_found_with_and_without_brackets() {
        let pool = init_memory_db().await.unwrap();
        for (stored, count) in [("[192.0.2.7]", 2), ("192.0.2.7", 1), ("2001:db8::7", 4)] {
            record_federation_failures(&pool, stored, GaveUp, count, NOW)
                .await
                .unwrap();
        }
        for (filter, domain, count) in [
            ("192.0.2.7", "[192.0.2.7]", 3),
            ("[192.0.2.7]", "[192.0.2.7]", 3),
            ("2001:DB8::7", "2001:db8::7", 4),
            ("[2001:db8::7]", "2001:db8::7", 4),
        ] {
            let rows = list_federation_failures(&pool, NOW, Some(filter))
                .await
                .unwrap();
            assert_eq!(rows.len(), 1, "{filter}");
            assert_eq!((rows[0].domain.as_str(), rows[0].count), (domain, count));
        }
    }

    #[tokio::test]
    async fn prune_drops_buckets_past_retention() {
        let pool = init_memory_db().await.unwrap();
        let old = NOW - FEDERATION_FAILURE_RETENTION_SECS - 2 * H;
        record_federation_failures(&pool, "peer.example", Expired, 1, old)
            .await
            .unwrap();
        record_federation_failures(&pool, "peer.example", Expired, 1, NOW)
            .await
            .unwrap();
        prune_federation_failures(&pool, NOW).await.unwrap();
        let left = list_federation_failures(&pool, 0, None).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].last_hour, failure_hour(NOW));
    }
}
