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

//! Tables created at startup instead of by a migration.
//!
//! An applied migration is recorded in `_sqlx_migrations`, and a build that does
//! not know it refuses to start. A migration that only adds a table would
//! therefore stop an operator from going back to the previous release. A table
//! that older builds can ignore belongs here instead.

use chatmail_types::{ChatmailError, Result};

use crate::pool::{DbConnection, DbPool};

struct StartupTable {
    name: &'static str,
    /// Single statements with `IF NOT EXISTS`.
    sqlite: &'static [&'static str],
    postgres: &'static [&'static str],
}

const STARTUP_TABLES: &[StartupTable] = &[
    // Network payload bytes. Site totals are kept per UTC day, per-account totals per UTC month
    // only, so the database never holds a day-by-day activity record of an account (No-Log).
    StartupTable {
        name: "bandwidth_site_daily",
        sqlite: &["CREATE TABLE IF NOT EXISTS bandwidth_site_daily (
    day TEXT NOT NULL,
    category TEXT NOT NULL,
    bytes_in INTEGER NOT NULL DEFAULT 0,
    bytes_out INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, category)
)"],
        postgres: &["CREATE TABLE IF NOT EXISTS bandwidth_site_daily (
    day TEXT NOT NULL,
    category TEXT NOT NULL,
    bytes_in BIGINT NOT NULL DEFAULT 0,
    bytes_out BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (day, category)
)"],
    },
    StartupTable {
        name: "bandwidth_user_monthly",
        sqlite: &["CREATE TABLE IF NOT EXISTS bandwidth_user_monthly (
    month TEXT NOT NULL,
    username TEXT NOT NULL,
    category TEXT NOT NULL,
    bytes_in INTEGER NOT NULL DEFAULT 0,
    bytes_out INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (month, username, category)
)"],
        postgres: &["CREATE TABLE IF NOT EXISTS bandwidth_user_monthly (
    month TEXT NOT NULL,
    username TEXT NOT NULL,
    category TEXT NOT NULL,
    bytes_in BIGINT NOT NULL DEFAULT 0,
    bytes_out BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (month, username, category)
)"],
    },
    // Final outbound federation failures, counted per peer domain, reason code and hour.
    // Holds no addresses, message ids or error text (No-Log); rows older than 30 days are pruned.
    StartupTable {
        name: "federation_failures",
        sqlite: &[
            "CREATE TABLE IF NOT EXISTS federation_failures (
    domain TEXT NOT NULL,
    reason TEXT NOT NULL,
    hour INTEGER NOT NULL,
    count INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (domain, reason, hour)
)",
            "CREATE INDEX IF NOT EXISTS federation_failures_hour_idx ON federation_failures (hour)",
        ],
        postgres: &[
            "CREATE TABLE IF NOT EXISTS federation_failures (
    domain TEXT NOT NULL,
    reason TEXT NOT NULL,
    hour BIGINT NOT NULL,
    count BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (domain, reason, hour)
)",
            "CREATE INDEX IF NOT EXISTS federation_failures_hour_idx ON federation_failures (hour)",
        ],
    },
];

/// Serializes processes that create a table in the same Postgres database, such as
/// the service and a CLI command. `IF NOT EXISTS` alone can fail in that race.
const POSTGRES_LOCK_KEY: i64 = 0x6d61_646d_6169_6c01;

/// Create the tables that are missing. Each one is created with its indexes in one
/// transaction, so a table that exists is complete and is left alone.
pub(crate) async fn ensure(pool: &DbPool) -> Result<()> {
    for table in STARTUP_TABLES {
        if crate::schema::table_exists(pool, table.name).await? {
            continue;
        }
        create(pool, table).await.map_err(ChatmailError::from)?;
        tracing::info!(table = table.name, "created database table");
    }
    Ok(())
}

async fn create(pool: &DbPool, table: &StartupTable) -> std::result::Result<(), sqlx::Error> {
    match pool.connection() {
        DbConnection::Sqlite(p) => {
            // Take the write lock first, so that a second process waits for it.
            let mut tx = p.begin_with("BEGIN IMMEDIATE").await?;
            for sql in table.sqlite {
                sqlx::query(*sql).execute(&mut *tx).await?;
            }
            tx.commit().await
        }
        DbConnection::Postgres(p) => {
            let mut tx = p.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(POSTGRES_LOCK_KEY)
                .execute(&mut *tx)
                .await?;
            for sql in table.postgres {
                sqlx::query(*sql).execute(&mut *tx).await?;
            }
            tx.commit().await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::run_migrations;
    use crate::schema::{legacy_madmail_schema_present, table_exists};
    use crate::sqlite_to_postgres::tests::LivePg;
    use crate::{
        add_bandwidth, bandwidth_day, bandwidth_month, db_execute, db_fetch_all, init_db,
        init_memory_db, list_federation_failures, list_site_bandwidth, list_user_bandwidth,
        record_federation_failures, BandwidthCategory, BandwidthDelta, ByteCount,
        FederationFailureReason,
    };

    /// The newest migration that released builds know. Raising it means that a server
    /// cannot go back to an earlier release: use [`STARTUP_TABLES`] for a new table.
    const LAST_SQLITE_MIGRATION: i64 = 20240601000000;
    const LAST_POSTGRES_MIGRATION: i64 = 20240701000000;

    async fn applied(pool: &DbPool) -> Vec<i64> {
        db_fetch_all!(
            pool,
            (i64,),
            "SELECT version FROM _sqlx_migrations ORDER BY version"
        )
        .unwrap()
        .into_iter()
        .map(|(v,)| v)
        .collect()
    }

    /// A database from a release without the table gets it, keeps its migration
    /// history, and keeps the rows on later starts.
    async fn upgrade_keeps_history(pool: &DbPool, last_migration: i64) {
        run_migrations(pool).await.unwrap();
        let history = applied(pool).await;
        assert_eq!(history.last(), Some(&last_migration));

        for table in STARTUP_TABLES {
            db_execute!(pool, &format!("DROP TABLE {}", table.name)).unwrap();
        }
        run_migrations(pool).await.unwrap();
        for table in STARTUP_TABLES {
            assert!(table_exists(pool, table.name).await.unwrap());
        }
        assert_eq!(applied(pool).await, history);

        let now = 1_800_000_000;
        let bytes = ByteCount {
            bytes_in: 3,
            bytes_out: 5,
        };
        let delta = BandwidthDelta {
            site: vec![(BandwidthCategory::Imap, bytes)],
            users: vec![("alice@test".into(), BandwidthCategory::Imap, bytes)],
        };
        for _ in 0..2 {
            add_bandwidth(pool, &delta, now).await.unwrap();
            run_migrations(pool).await.unwrap();
        }
        let twice = ByteCount {
            bytes_in: 6,
            bytes_out: 10,
        };
        let site = list_site_bandwidth(pool, &bandwidth_day(now))
            .await
            .unwrap();
        assert_eq!((site.len(), site[0].bytes), (1, twice));
        let users = list_user_bandwidth(pool, &bandwidth_month(now), None, 10)
            .await
            .unwrap();
        assert_eq!((users.len(), users[0].total), (1, twice));

        let hour = 1_800_000_000;
        for _ in 0..2 {
            let reason = FederationFailureReason::Expired;
            record_federation_failures(pool, "peer.example", reason, 1, hour)
                .await
                .unwrap();
            run_migrations(pool).await.unwrap();
        }
        let rows = list_federation_failures(pool, hour, None).await.unwrap();
        assert_eq!((rows.len(), rows[0].count), (1, 2));
        assert_eq!(applied(pool).await, history);
    }

    #[tokio::test]
    async fn sqlite_upgrade_keeps_migration_history() {
        let pool = init_memory_db().await.unwrap();
        upgrade_keeps_history(&pool, LAST_SQLITE_MIGRATION).await;
    }

    #[tokio::test]
    async fn postgres_upgrade_keeps_migration_history() {
        let Some(pg) = LivePg::create().await else {
            return;
        };
        upgrade_keeps_history(&pg.connect().await, LAST_POSTGRES_MIGRATION).await;
        pg.drop().await;
    }

    async fn legacy_database_gets_tables(pool: &DbPool) {
        db_execute!(
            pool,
            "CREATE TABLE schema_version (version INTEGER NOT NULL)"
        )
        .unwrap();
        for _ in 0..2 {
            assert!(legacy_madmail_schema_present(pool).await.unwrap());
            run_migrations(pool).await.unwrap();
        }
        for table in STARTUP_TABLES {
            assert!(table_exists(pool, table.name).await.unwrap());
        }
        assert!(!table_exists(pool, "_sqlx_migrations").await.unwrap());
    }

    #[tokio::test]
    async fn legacy_sqlite_gets_tables() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::connect_database(&chatmail_config::DatabaseConfig {
            driver: chatmail_config::DbDriver::Sqlite3,
            dsn: dir.path().join("legacy.db").display().to_string(),
        })
        .await
        .unwrap();
        legacy_database_gets_tables(&pool).await;
    }

    #[tokio::test]
    async fn legacy_postgres_gets_tables() {
        let Some(pg) = LivePg::create().await else {
            return;
        };
        legacy_database_gets_tables(&pg.connect().await).await;
        pg.drop().await;
    }

    /// The service and CLI commands can open an upgraded database at the same time.
    async fn create_concurrently(pools: Vec<DbPool>) {
        for _ in 0..20 {
            for table in STARTUP_TABLES {
                db_execute!(&pools[0], &format!("DROP TABLE {}", table.name)).unwrap();
            }
            let tasks: Vec<_> = pools
                .iter()
                .cloned()
                .map(|pool| {
                    tokio::spawn(async move {
                        for table in STARTUP_TABLES {
                            create(&pool, table).await.unwrap();
                        }
                    })
                })
                .collect();
            for task in tasks {
                task.await.unwrap();
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_tables_can_be_created_concurrently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chatmail.db");
        let mut pools = Vec::new();
        for _ in 0..4 {
            pools.push(init_db(&path).await.unwrap());
        }
        create_concurrently(pools).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn postgres_tables_can_be_created_concurrently() {
        let Some(pg) = LivePg::create().await else {
            return;
        };
        let mut pools = Vec::new();
        for _ in 0..4 {
            pools.push(pg.connect().await);
        }
        run_migrations(&pools[0]).await.unwrap();
        create_concurrently(pools).await;
        pg.drop().await;
    }
}
