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

//! Network payload byte totals (TDD 22-bandwidth-monitoring).
//!
//! Site totals are stored per UTC day and category. Per-account totals are stored per UTC
//! month and category only: a daily per-account history would be an activity record, which
//! the No-Log policy avoids. `chatmail-state` counts in memory and adds deltas here.

use sqlx::AssertSqlSafe;
use time::{Date, Month, OffsetDateTime};

use crate::pool::{pg_sql, DbConnection, DbPool};
use chatmail_types::{ChatmailError, Result};

/// Site rows are kept for this many days.
pub const BANDWIDTH_SITE_RETENTION_DAYS: i64 = 400;

/// What the bytes were used for. Stored as [`Self::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BandwidthCategory {
    /// IMAP `FETCH` responses and `APPEND` uploads.
    Imap,
    /// Messages submitted by this server's own users over SMTP.
    Smtp,
    /// Server-to-server mail, over HTTP `/mxdeliv` or SMTP.
    Federation,
    /// Messages read and sent over WebIMAP / WebSMTP.
    Web,
    /// Calls relayed by the TURN server. Counted for the site only.
    TurnRelay,
}

impl BandwidthCategory {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Imap,
        Self::Smtp,
        Self::Federation,
        Self::Web,
        Self::TurnRelay,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Imap => "imap",
            Self::Smtp => "smtp",
            Self::Federation => "federation",
            Self::Web => "web",
            Self::TurnRelay => "turn_relay",
        }
    }
}

/// Bytes received (`bytes_in`) and sent (`bytes_out`) by this server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ByteCount {
    pub bytes_in: u64,
    pub bytes_out: u64,
}

impl ByteCount {
    pub fn is_zero(&self) -> bool {
        self.bytes_in == 0 && self.bytes_out == 0
    }

    pub fn add(&mut self, other: Self) {
        self.bytes_in = self.bytes_in.saturating_add(other.bytes_in);
        self.bytes_out = self.bytes_out.saturating_add(other.bytes_out);
    }
}

/// Bytes counted since the previous flush.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BandwidthDelta {
    pub site: Vec<(BandwidthCategory, ByteCount)>,
    pub users: Vec<(String, BandwidthCategory, ByteCount)>,
}

fn utc_date(unix: i64) -> Date {
    OffsetDateTime::from_unix_timestamp(unix)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .date()
}

fn format_month(year: i32, month: Month) -> String {
    format!("{year:04}-{:02}", u8::from(month))
}

/// UTC day containing `unix`, as `YYYY-MM-DD`.
pub fn bandwidth_day(unix: i64) -> String {
    let d = utc_date(unix);
    format!("{}-{:02}", format_month(d.year(), d.month()), d.day())
}

/// UTC month containing `unix`, as `YYYY-MM`.
pub fn bandwidth_month(unix: i64) -> String {
    let d = utc_date(unix);
    format_month(d.year(), d.month())
}

/// UTC month before the one containing `unix`, as `YYYY-MM`.
pub fn previous_bandwidth_month(unix: i64) -> String {
    let d = utc_date(unix);
    let year = match d.month() {
        Month::January => d.year() - 1,
        _ => d.year(),
    };
    format_month(year, d.month().previous())
}

fn db_int(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn count(bytes_in: i64, bytes_out: i64) -> ByteCount {
    ByteCount {
        bytes_in: bytes_in.max(0) as u64,
        bytes_out: bytes_out.max(0) as u64,
    }
}

const ADD_SITE: &str = "INSERT INTO bandwidth_site_daily (day, category, bytes_in, bytes_out) \
     VALUES (?, ?, ?, ?) ON CONFLICT(day, category) DO UPDATE SET \
     bytes_in = bandwidth_site_daily.bytes_in + excluded.bytes_in, \
     bytes_out = bandwidth_site_daily.bytes_out + excluded.bytes_out";

const ADD_USER: &str = "INSERT INTO bandwidth_user_monthly \
     (month, username, category, bytes_in, bytes_out) \
     VALUES (?, ?, ?, ?, ?) ON CONFLICT(month, username, category) DO UPDATE SET \
     bytes_in = bandwidth_user_monthly.bytes_in + excluded.bytes_in, \
     bytes_out = bandwidth_user_monthly.bytes_out + excluded.bytes_out";

/// Add `delta` to the day and month containing `now`.
///
/// One transaction: on error nothing was added, so the caller can retry the whole delta.
pub async fn add_bandwidth(pool: &DbPool, delta: &BandwidthDelta, now: i64) -> Result<()> {
    let day = bandwidth_day(now);
    let month = bandwidth_month(now);
    macro_rules! add_in_tx {
        ($p:expr, $site_sql:expr, $user_sql:expr) => {{
            let mut tx = $p.begin().await.map_err(ChatmailError::from)?;
            for (category, n) in &delta.site {
                sqlx::query(AssertSqlSafe($site_sql))
                    .bind(&day)
                    .bind(category.as_str())
                    .bind(db_int(n.bytes_in))
                    .bind(db_int(n.bytes_out))
                    .execute(&mut *tx)
                    .await
                    .map_err(ChatmailError::from)?;
            }
            for (user, category, n) in &delta.users {
                sqlx::query(AssertSqlSafe($user_sql))
                    .bind(&month)
                    .bind(user)
                    .bind(category.as_str())
                    .bind(db_int(n.bytes_in))
                    .bind(db_int(n.bytes_out))
                    .execute(&mut *tx)
                    .await
                    .map_err(ChatmailError::from)?;
            }
            tx.commit().await.map_err(ChatmailError::from)
        }};
    }
    match pool.connection() {
        DbConnection::Sqlite(p) => add_in_tx!(p, ADD_SITE.to_string(), ADD_USER.to_string()),
        DbConnection::Postgres(p) => {
            let (site, user) = (pg_sql(ADD_SITE), pg_sql(ADD_USER));
            add_in_tx!(p, site.clone(), user.clone())
        }
    }
}

/// Totals of one category on one UTC day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteBandwidthRow {
    pub day: String,
    pub category: String,
    pub bytes: ByteCount,
}

/// Site rows from `since_day` (`YYYY-MM-DD`) on, oldest first. Days without traffic have no row.
pub async fn list_site_bandwidth(pool: &DbPool, since_day: &str) -> Result<Vec<SiteBandwidthRow>> {
    let rows: Vec<(String, String, i64, i64)> = crate::db_fetch_all!(
        pool,
        (String, String, i64, i64),
        "SELECT day, category, bytes_in, bytes_out FROM bandwidth_site_daily \
         WHERE day >= ? ORDER BY day, category",
        since_day
    )?;
    Ok(rows
        .into_iter()
        .map(|(day, category, i, o)| SiteBandwidthRow {
            day,
            category,
            bytes: count(i, o),
        })
        .collect())
}

/// One account's totals for a month.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserBandwidth {
    pub username: String,
    pub total: ByteCount,
    pub by_category: Vec<(String, ByteCount)>,
}

/// Accounts with traffic in `month` (`YYYY-MM`), highest `bytes_in + bytes_out` first.
///
/// With `username` set, only that account is returned.
pub async fn list_user_bandwidth(
    pool: &DbPool,
    month: &str,
    username: Option<&str>,
    limit: i64,
) -> Result<Vec<UserBandwidth>> {
    type Row = (String, String, i64, i64);
    let rows: Vec<Row> = match username {
        Some(user) => crate::db_fetch_all!(
            pool,
            Row,
            "SELECT username, category, bytes_in, bytes_out FROM bandwidth_user_monthly \
             WHERE month = ? AND username = ? ORDER BY category",
            month,
            user
        )?,
        None => crate::db_fetch_all!(
            pool,
            Row,
            "SELECT username, category, bytes_in, bytes_out FROM bandwidth_user_monthly \
             WHERE month = ? AND username IN ( \
                 SELECT username FROM bandwidth_user_monthly WHERE month = ? \
                 GROUP BY username ORDER BY SUM(bytes_in + bytes_out) DESC, username LIMIT ?) \
             ORDER BY username, category",
            month,
            month,
            limit
        )?,
    };
    let mut users: Vec<UserBandwidth> = Vec::new();
    for (username, category, i, o) in rows {
        let bytes = count(i, o);
        if users.last().is_none_or(|u| u.username != username) {
            users.push(UserBandwidth {
                username,
                total: ByteCount::default(),
                by_category: Vec::new(),
            });
        }
        if let Some(user) = users.last_mut() {
            user.total.add(bytes);
            user.by_category.push((category, bytes));
        }
    }
    // Stable sort: equal totals stay in username order.
    users.sort_by_key(|u| std::cmp::Reverse(u.total.bytes_in.saturating_add(u.total.bytes_out)));
    Ok(users)
}

/// Number of accounts with traffic in `month`.
pub async fn count_bandwidth_users(pool: &DbPool, month: &str) -> Result<i64> {
    crate::db_fetch_scalar!(
        pool,
        i64,
        "SELECT COUNT(DISTINCT username) FROM bandwidth_user_monthly WHERE month = ?",
        month
    )
}

/// Drop an account's totals (called when the account is deleted).
pub async fn delete_user_bandwidth(pool: &DbPool, username: &str) -> Result<()> {
    crate::db_execute!(
        pool,
        "DELETE FROM bandwidth_user_monthly WHERE username = ?",
        username
    )
}

/// Drop site days past retention, and account months before the previous month.
pub async fn prune_bandwidth(pool: &DbPool, now: i64) -> Result<()> {
    crate::db_execute!(
        pool,
        "DELETE FROM bandwidth_site_daily WHERE day < ?",
        bandwidth_day(now - BANDWIDTH_SITE_RETENTION_DAYS * 86_400)
    )?;
    crate::db_execute!(
        pool,
        "DELETE FROM bandwidth_user_monthly WHERE month < ?",
        previous_bandwidth_month(now)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_memory_db;
    use BandwidthCategory::*;

    const DAY: i64 = 86_400;
    /// 2027-01-15 08:00:00 UTC.
    const NOW: i64 = 1_800_000_000;

    fn bytes(bytes_in: u64, bytes_out: u64) -> ByteCount {
        ByteCount {
            bytes_in,
            bytes_out,
        }
    }

    #[test]
    fn periods_are_utc_and_cross_year_ends() {
        assert_eq!(bandwidth_day(NOW), "2027-01-15");
        assert_eq!(bandwidth_month(NOW), "2027-01");
        assert_eq!(previous_bandwidth_month(NOW), "2026-12");
        // 2026-12-31 23:59:59 and one second later.
        let new_year = 1_798_761_600;
        assert_eq!(bandwidth_day(new_year - 1), "2026-12-31");
        assert_eq!(bandwidth_day(new_year), "2027-01-01");
        assert_eq!(previous_bandwidth_month(new_year - 1), "2026-11");
    }

    #[tokio::test]
    async fn deltas_add_up_per_day_and_month() {
        let pool = init_memory_db().await.unwrap();
        let delta = BandwidthDelta {
            site: vec![(Imap, bytes(1, 10)), (Federation, bytes(5, 0))],
            users: vec![("a@test".into(), Imap, bytes(1, 10))],
        };
        add_bandwidth(&pool, &delta, NOW).await.unwrap();
        add_bandwidth(&pool, &delta, NOW).await.unwrap();
        add_bandwidth(&pool, &delta, NOW + DAY).await.unwrap();

        let site = list_site_bandwidth(&pool, "2027-01-01").await.unwrap();
        let got: Vec<_> = site
            .iter()
            .map(|r| (r.day.as_str(), r.category.as_str(), r.bytes))
            .collect();
        assert_eq!(
            got,
            vec![
                ("2027-01-15", "federation", bytes(10, 0)),
                ("2027-01-15", "imap", bytes(2, 20)),
                ("2027-01-16", "federation", bytes(5, 0)),
                ("2027-01-16", "imap", bytes(1, 10)),
            ]
        );
        let users = list_user_bandwidth(&pool, "2027-01", None, 10)
            .await
            .unwrap();
        assert_eq!(users.len(), 1, "accounts are summed over the month");
        assert_eq!(users[0].total, bytes(3, 30));
    }

    #[tokio::test]
    async fn users_are_ranked_limited_and_filtered() {
        let pool = init_memory_db().await.unwrap();
        let delta = BandwidthDelta {
            site: vec![],
            users: vec![
                ("a@test".into(), Imap, bytes(0, 10)),
                ("b@test".into(), Imap, bytes(0, 60)),
                ("b@test".into(), Smtp, bytes(40, 0)),
                ("c@test".into(), Web, bytes(0, 50)),
            ],
        };
        add_bandwidth(&pool, &delta, NOW).await.unwrap();
        let top = list_user_bandwidth(&pool, "2027-01", None, 2)
            .await
            .unwrap();
        let names: Vec<_> = top.iter().map(|u| u.username.as_str()).collect();
        assert_eq!(names, vec!["b@test", "c@test"]);
        assert_eq!(top[0].total, bytes(40, 60));
        assert_eq!(top[0].by_category.len(), 2);
        assert_eq!(count_bandwidth_users(&pool, "2027-01").await.unwrap(), 3);

        let one = list_user_bandwidth(&pool, "2027-01", Some("a@test"), 1)
            .await
            .unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].total, bytes(0, 10));
        assert!(list_user_bandwidth(&pool, "2026-12", None, 10)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn prune_keeps_current_and_previous_month_of_accounts() {
        let pool = init_memory_db().await.unwrap();
        let delta = BandwidthDelta {
            site: vec![(Imap, bytes(0, 1))],
            users: vec![("a@test".into(), Imap, bytes(0, 1))],
        };
        // January, December and November; then one day past the site retention.
        for at in [
            NOW,
            NOW - 30 * DAY,
            NOW - 60 * DAY,
            NOW - (BANDWIDTH_SITE_RETENTION_DAYS + 1) * DAY,
        ] {
            add_bandwidth(&pool, &delta, at).await.unwrap();
        }
        prune_bandwidth(&pool, NOW).await.unwrap();
        for (month, n) in [("2027-01", 1), ("2026-12", 1), ("2026-11", 0)] {
            assert_eq!(
                count_bandwidth_users(&pool, month).await.unwrap(),
                n,
                "{month}"
            );
        }
        assert_eq!(list_site_bandwidth(&pool, "").await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn deleting_an_account_drops_its_totals() {
        let pool = init_memory_db().await.unwrap();
        let delta = BandwidthDelta {
            site: vec![(Imap, bytes(0, 1))],
            users: vec![
                ("a@test".into(), Imap, bytes(0, 1)),
                ("b@test".into(), Imap, bytes(0, 1)),
            ],
        };
        add_bandwidth(&pool, &delta, NOW).await.unwrap();
        crate::passwords::delete_user(&pool, "a@test")
            .await
            .unwrap();
        let left = list_user_bandwidth(&pool, "2027-01", None, 10)
            .await
            .unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].username, "b@test");
        assert_eq!(list_site_bandwidth(&pool, "").await.unwrap().len(), 1);
    }
}
