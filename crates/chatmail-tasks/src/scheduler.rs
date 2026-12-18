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

//! In-process maintenance scheduler (started with `chatmail run`).

use std::sync::Arc;

use chatmail_config::AppConfig;
use chatmail_db::DbPool;
use chatmail_storage::MailboxStore;
use std::path::Path;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info};

use crate::cert_renew::CertificateRenewer;
use crate::config::{
    MaintenanceConfig, AUTO_PURGE_SEEN_INTERVAL, CERT_RENEWAL_INTERVAL, PERIODIC_INTERVAL,
};
use crate::jobs::{
    run_all_configured, run_auto_purge_seen_if_enabled, run_certificate_renewal, TaskContext,
};

pub struct MaintenanceHandle {
    cancel: CancellationToken,
    join: JoinHandle<()>,
}

impl MaintenanceHandle {
    pub fn shutdown(self) {
        self.cancel.cancel();
    }

    pub async fn wait(self) {
        let _ = self.join.await;
    }
}

/// Background loops: hourly retention jobs, 15s auto-purge seen, daily autocert renewal.
pub fn spawn_maintenance_scheduler(
    pool: DbPool,
    state_dir: &Path,
    file_config: &AppConfig,
    cert_renewer: Option<Arc<dyn CertificateRenewer>>,
) -> MaintenanceHandle {
    let cancel = CancellationToken::new();
    let cancel_child = cancel.clone();
    let state_dir = state_dir.to_path_buf();
    let file_config = file_config.clone();

    let join = tokio::spawn(async move {
        let mailbox = MailboxStore::new(&state_dir);
        let maintenance = match MaintenanceConfig::from_runtime(&pool, &file_config).await {
            Ok(m) => m,
            Err(e) => {
                error!("maintenance: invalid config: {e}");
                return;
            }
        };

        let mut periodic_tick = tokio::time::interval(PERIODIC_INTERVAL);
        periodic_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut seen_tick = tokio::time::interval(AUTO_PURGE_SEEN_INTERVAL);
        seen_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut cert_tick = cert_renewer.as_ref().map(|_| {
            let mut tick = tokio::time::interval(CERT_RENEWAL_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick
        });

        // First run after one interval (Madmail starts ticker then waits).
        periodic_tick.tick().await;
        seen_tick.tick().await;
        if let Some(tick) = cert_tick.as_mut() {
            tick.tick().await;
        }

        loop {
            tokio::select! {
                _ = cancel_child.cancelled() => break,
                _ = periodic_tick.tick() => {
                    let ctx = TaskContext {
                        pool: &pool,
                        mailbox: &mailbox,
                        maintenance: &maintenance,
                    };
                    match run_all_configured(&ctx).await {
                        Ok(report) => {
                            for o in report.outcomes {
                                if o.skipped {
                                    debug!(task = o.task.name(), "maintenance: skipped");
                                } else {
                                    debug!(
                                        task = o.task.name(),
                                        deleted = o.deleted,
                                        detail = ?o.detail,
                                        "maintenance: completed"
                                    );
                                }
                            }
                        }
                        Err(e) => error!("maintenance periodic run failed: {e}"),
                    }
                }
                _ = seen_tick.tick() => {
                    match run_auto_purge_seen_if_enabled(&pool, &mailbox).await {
                        Ok(Some(n)) if n > 0 => {
                            debug!(deleted = n, "auto-purge seen messages");
                        }
                        Ok(_) => {}
                        Err(e) => error!("auto-purge seen failed: {e}"),
                    }
                }
                _ = async {
                    if let Some(tick) = cert_tick.as_mut() {
                        tick.tick().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if cert_renewer.is_some() => {
                    if let Some(renewer) = cert_renewer.as_ref() {
                        match run_certificate_renewal(renewer.as_ref()).await {
                            Ok(outcome) if outcome.skipped => {
                                debug!(
                                    detail = ?outcome.detail,
                                    "certificate renewal: skipped"
                                );
                            }
                            Ok(outcome) if outcome.renewed => {
                                info!(
                                    detail = ?outcome.detail,
                                    "certificate renewal: completed"
                                );
                            }
                            Ok(_) => {}
                            Err(e) => error!("certificate renewal failed: {e}"),
                        }
                    }
                }
            }
        }
    });

    MaintenanceHandle { cancel, join }
}

/// The scheduler on a paused clock: each timer fires its job, and shutdown
/// stops the loop.
#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::spawn_maintenance_scheduler;
    use crate::cert_renew::{CertRenewOutcome, CertificateRenewer};
    use crate::config::PERIODIC_INTERVAL;
    use async_trait::async_trait;
    use chatmail_config::AppConfig;
    use chatmail_db::{init_memory_db, set_setting, settings_keys};
    use chatmail_storage::MailboxStore;
    use chatmail_types::{ChatmailError, Result};

    /// Answers skipped, renewed, then an error, and counts calls.
    struct FakeRenewer(AtomicUsize);

    #[async_trait]
    impl CertificateRenewer for FakeRenewer {
        async fn renew_if_needed(&self) -> Result<CertRenewOutcome> {
            match self.0.fetch_add(1, Ordering::SeqCst) % 4 {
                0 => Ok(CertRenewOutcome::skipped("still valid")),
                1 => Ok(CertRenewOutcome::renewed("new cert")),
                2 => Ok(CertRenewOutcome {
                    renewed: false,
                    skipped: false,
                    detail: None,
                }),
                _ => Err(ChatmailError::config("acme down")),
            }
        }
    }

    /// A file-backed SQLite pool whose acquire timeout is far beyond any
    /// timer here, so the paused clock's auto-advance cannot expire it.
    async fn paused_safe_pool(dir: &std::path::Path) -> chatmail_db::DbPool {
        let path = dir.join("app.db");
        drop(chatmail_db::init_db(&path).await.unwrap());
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&path);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(10 * 365 * 24 * 3600))
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(opts)
            .await
            .unwrap();
        chatmail_db::DbPool::Sqlite(pool)
    }

    /// Real time `advance_until` waits before it fails.
    const ADVANCE_DEADLINE: Duration = Duration::from_secs(30);

    /// Advance the paused clock in small steps until `done` holds.
    ///
    /// The scheduler's database queries and filesystem work run on other
    /// threads in real time, so a fixed step count fails on a slow runner.
    /// Give up after a real-time deadline instead. Extra steps only fire more
    /// ticks, which the jobs here tolerate.
    async fn advance_until(step: Duration, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + ADVANCE_DEADLINE;
        while std::time::Instant::now() < deadline {
            if done() {
                return;
            }
            tokio::time::advance(step).await;
            // Let spawned filesystem work finish on the blocking pool.
            tokio::time::sleep(Duration::from_millis(1)).await;
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(done(), "condition not reached within {ADVANCE_DEADLINE:?}");
    }

    #[tokio::test]
    async fn timers_run_purge_retention_and_renewal() {
        let dir = tempfile::tempdir().unwrap();
        let pool = paused_safe_pool(dir.path()).await;
        set_setting(&pool, settings_keys::AUTO_PURGE_SEEN, "enabled")
            .await
            .unwrap();
        set_setting(&pool, settings_keys::MESSAGE_RETENTION_ENABLED, "true")
            .await
            .unwrap();
        set_setting(&pool, settings_keys::MESSAGE_RETENTION, "30d")
            .await
            .unwrap();

        let store = MailboxStore::new(dir.path());
        let md = store.maildir_for_user("alice@example.org");
        for d in [&md.cur, &md.new, &md.tmp] {
            std::fs::create_dir_all(d).unwrap();
        }
        let seen = md.cur.join("1.msg:2,S");
        std::fs::write(&seen, "seen").unwrap();
        let unread = md.new.join("2.msg");
        std::fs::write(&unread, "unread").unwrap();

        let mut cfg = AppConfig::default();
        cfg.unused_account_retention = Some("720h".into());
        let renewer = Arc::new(FakeRenewer(AtomicUsize::new(0)));
        tokio::time::pause();
        let handle = spawn_maintenance_scheduler(
            pool.clone(),
            dir.path(),
            &cfg,
            Some(renewer.clone() as Arc<dyn CertificateRenewer>),
        );

        // Nothing runs before the first interval has passed.
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(seen.exists());

        // Seen-message purge after its 15 s interval; unread mail stays.
        advance_until(Duration::from_secs(1), || !seen.exists()).await;
        assert!(unread.exists());

        // Periodic retention jobs and four daily renewal checks.
        tokio::time::advance(PERIODIC_INTERVAL).await;
        advance_until(Duration::from_secs(3600), || {
            renewer.0.load(Ordering::SeqCst) >= 4
        })
        .await;

        handle.shutdown();
    }

    #[tokio::test]
    async fn disabled_purge_and_no_renewer_still_tick() {
        let dir = tempfile::tempdir().unwrap();
        let pool = paused_safe_pool(dir.path()).await;
        let store = MailboxStore::new(dir.path());
        let md = store.maildir_for_user("bob@example.org");
        std::fs::create_dir_all(&md.cur).unwrap();
        let seen = md.cur.join("1.msg:2,S");
        std::fs::write(&seen, "seen").unwrap();

        tokio::time::pause();
        let handle = spawn_maintenance_scheduler(pool, dir.path(), &AppConfig::default(), None);
        for _ in 0..5 {
            tokio::time::advance(PERIODIC_INTERVAL).await;
            tokio::task::yield_now().await;
        }
        assert!(seen.exists(), "auto-purge is off by default");
        handle.shutdown();
    }

    #[tokio::test]
    async fn invalid_retention_config_stops_the_scheduler() {
        let dir = tempfile::tempdir().unwrap();
        let pool = init_memory_db().await.unwrap();
        let mut cfg = AppConfig::default();
        cfg.unused_account_retention = Some("forever".into());
        let handle = spawn_maintenance_scheduler(pool, dir.path(), &cfg, None);
        tokio::time::timeout(Duration::from_secs(5), handle.wait())
            .await
            .expect("scheduler exits on bad config");
    }
}
