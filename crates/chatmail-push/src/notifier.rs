// Copyright (C) 2026 themadorg
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chatmail_db::DbPool;
use dashmap::DashMap;
use reqwest::Client;

use crate::mode::{record_delivery_failure, record_delivery_success};
use crate::stats::record_successful_delivery;
use crate::store::{list_all_device_tokens, list_device_tokens, remove_device_token};

/// Per-request timeout; deliveries slower than this count as failures.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(20);
const BASE_DELAY_SECS: f64 = 8.0;
const DROP_DEADLINE: Duration = Duration::from_secs(5 * 60 * 60);

struct Inner {
    queue_dir: PathBuf,
    url: Option<String>,
    pending: dashmap::DashSet<(String, String)>,
    client: Client,
    pool: DbPool,
    /// In-memory cache of registered device tokens per user so large-group fan-out never
    /// spawns K SQLite queries per message.
    token_cache: DashMap<String, Arc<[String]>>,
    hydrated: AtomicBool,
}

/// Queues device-token POSTs with exponential backoff (persistent crash recovery).
#[derive(Clone)]
pub struct PushNotifier {
    inner: Arc<Inner>,
    /// Guard startup requeue so it runs once.
    requeued: Arc<AtomicBool>,
}

impl PushNotifier {
    pub fn new(pool: DbPool, queue_dir: PathBuf, url: Option<String>) -> Self {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(CONNECTION_TIMEOUT)
            .build()
            .expect("reqwest client");
        Self {
            inner: Arc::new(Inner {
                queue_dir,
                url,
                pending: Default::default(),
                client,
                pool,
                token_cache: DashMap::new(),
                hydrated: AtomicBool::new(false),
            }),
            requeued: Default::default(),
        }
    }

    /// Hydrate all active device tokens into RAM once at startup/reload.
    pub async fn hydrate(&self) -> chatmail_types::Result<()> {
        let rows = list_all_device_tokens(&self.inner.pool).await?;
        let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
        for (user, tok) in rows {
            grouped.entry(user).or_default().push(tok);
        }
        self.inner.token_cache.clear();
        for (user, toks) in grouped {
            self.inner.token_cache.insert(user, Arc::from(toks));
        }
        self.inner.hydrated.store(true, Ordering::Release);
        Ok(())
    }

    /// Update the in-memory cache after `SETMETADATA /private/devicetoken` writes to DB.
    pub fn record_device_token(&self, username: &str, token: &str) {
        if let Some(mut entry) = self.inner.token_cache.get_mut(username) {
            if entry.iter().any(|t| t == token) {
                return;
            }
            let mut next = entry.to_vec();
            next.push(token.to_string());
            *entry = Arc::from(next);
        } else {
            self.inner
                .token_cache
                .insert(username.to_string(), Arc::from(vec![token.to_string()]));
        }
    }

    /// Remove a stale token from the in-memory cache (e.g. after 410 Gone).
    pub fn evict_device_token(&self, username: &str, token: &str) {
        let mut empty = false;
        if let Some(mut entry) = self.inner.token_cache.get_mut(username) {
            let next: Vec<String> = entry
                .iter()
                .filter(|t| t.as_str() != token)
                .cloned()
                .collect();
            empty = next.is_empty();
            if !empty {
                *entry = Arc::from(next);
            }
        }
        if empty {
            self.inner.token_cache.remove(username);
        }
    }

    /// Scan `queue_dir` for pending jobs after restart.
    pub async fn requeue_persistent(&self) {
        if self.requeued.swap(true, Ordering::AcqRel) {
            return;
        }
        let dir = self.inner.queue_dir.clone();
        let mut jobs = Vec::new();
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            return;
        };
        while let Ok(Some(ent)) = entries.next_entry().await {
            let path = ent.path();
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.ends_with(".tmp") {
                let _ = tokio::fs::remove_file(&path).await;
                continue;
            }
            let Ok(text) = tokio::fs::read_to_string(&path).await else {
                let _ = tokio::fs::remove_file(&path).await;
                continue;
            };
            let mut lines = text.lines();
            let Some(username) = lines.next().map(|s| s.to_string()) else {
                let _ = tokio::fs::remove_file(&path).await;
                continue;
            };
            let Some(_start_ts_s) = lines.next() else {
                let _ = tokio::fs::remove_file(&path).await;
                continue;
            };
            let Some(token) = lines.next().map(|s| s.to_string()) else {
                let _ = tokio::fs::remove_file(&path).await;
                continue;
            };
            let job = PersistentJob {
                path,
                username,
                token,
            };
            if self
                .inner
                .pending
                .insert((job.username.clone(), job.token.clone()))
            {
                jobs.push(job);
            } else {
                let _ = tokio::fs::remove_file(job.path).await;
            }
        }
        for job in jobs {
            self.spawn_notify_chain(job, 0);
        }
    }

    /// Notify all registered devices for `username` after inbound mail (not self-sent).
    ///
    /// Fast path: when hydrated (normal daemon operation), checks the in-memory `token_cache`
    /// with zero allocations, zero task spawns, and zero SQLite queries for users without tokens.
    pub fn notify_inbound(&self, username: &str) {
        if let Some(cached) = self.inner.token_cache.get(username) {
            if cached.is_empty() {
                return;
            }
            let tokens = Arc::clone(cached.value());
            let n = self.clone();
            let user = username.to_string();
            tokio::spawn(async move {
                n.new_message_for_user(&user, &tokens).await;
            });
            return;
        }
        if self.inner.hydrated.load(Ordering::Acquire) {
            // Hydrated cache knows every user with tokens; absence means zero tokens.
            return;
        }
        let n = self.clone();
        let user = username.to_string();
        let pool = self.inner.pool.clone();
        tokio::spawn(async move {
            let Ok(tokens) = list_device_tokens(&pool, &user).await else {
                return;
            };
            let shared: Arc<[String]> = Arc::from(tokens);
            n.inner
                .token_cache
                .insert(user.clone(), Arc::clone(&shared));
            if shared.is_empty() {
                return;
            }
            n.new_message_for_user(&user, &shared).await;
        });
    }

    async fn new_message_for_user(&self, username: &str, tokens: &[String]) {
        let start_ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        for token in tokens {
            let key = (username.to_owned(), token.clone());
            if !self.inner.pending.insert(key.clone()) {
                continue;
            }
            let tmp = self
                .inner
                .queue_dir
                .join(format!("{}.tmp", uuid::Uuid::new_v4()));
            let final_path = self.inner.queue_dir.join(uuid::Uuid::new_v4().to_string());
            let body = format!("{username}\n{start_ts}\n{token}");
            if tokio::fs::write(&tmp, body.as_bytes()).await.is_err() {
                self.inner.pending.remove(&key);
                continue;
            }
            if tokio::fs::rename(&tmp, &final_path).await.is_err() {
                self.inner.pending.remove(&key);
                let _ = tokio::fs::remove_file(&tmp).await;
                continue;
            }
            let job = PersistentJob {
                path: final_path,
                username: username.to_string(),
                token: token.clone(),
            };
            self.spawn_notify_chain(job, 0);
        }
    }

    fn spawn_notify_chain(&self, job: PersistentJob, retry: u32) {
        let n = self.clone();
        tokio::spawn(async move {
            let key = (job.username.clone(), job.token.clone());
            n.notify_loop(job, retry).await;
            n.inner.pending.remove(&key);
        });
    }

    async fn notify_loop(&self, job: PersistentJob, mut retry: u32) {
        let start = Instant::now();
        loop {
            if start.elapsed() > DROP_DEADLINE {
                let _ = tokio::fs::remove_file(&job.path).await;
                tracing::error!(user = %job.username, "push notification exceeded deadline");
                record_delivery_failure(&self.inner.pool).await;
                return;
            }

            let delay = if retry == 0 {
                Duration::ZERO
            } else {
                Duration::from_secs_f64(BASE_DELAY_SECS.powi(retry as i32))
            };
            if delay > Duration::ZERO {
                tokio::time::sleep(delay.min(DROP_DEADLINE.saturating_sub(start.elapsed()))).await;
                if start.elapsed() >= DROP_DEADLINE {
                    continue;
                }
            }

            let url = match &self.inner.url {
                Some(url) => url.clone(),
                None => {
                    let pool = &self.inner.pool;
                    let Ok(enabled) = crate::push_runtime_enabled(pool).await else {
                        retry += 1;
                        continue;
                    };
                    if !enabled {
                        let _ = tokio::fs::remove_file(&job.path).await;
                        return;
                    }
                    let Some(url) = crate::notify_url(pool)
                        .await
                        .ok()
                        .and_then(|u| crate::validate_notify_url(&u))
                    else {
                        tracing::warn!("push notifier configuration unavailable");
                        retry += 1;
                        continue;
                    };
                    url
                }
            };
            let response = self
                .inner
                .client
                .post(url)
                .body(job.token.clone())
                .send()
                .await;

            match response {
                Ok(res) => {
                    let code = res.status();
                    if code.is_success() {
                        let _ = tokio::fs::remove_file(&job.path).await;
                        record_delivery_success();
                        record_successful_delivery();
                        tracing::debug!(user = %job.username, "push notification delivered");
                        return;
                    }
                    if code == reqwest::StatusCode::GONE {
                        let _ =
                            remove_device_token(&self.inner.pool, &job.username, &job.token).await;
                        self.evict_device_token(&job.username, &job.token);
                        let _ = tokio::fs::remove_file(&job.path).await;
                        tracing::info!(user = %job.username, "removed stale push token (410 Gone)");
                        record_delivery_failure(&self.inner.pool).await;
                        return;
                    }
                    tracing::warn!(user = %job.username, status = %code, "push notification HTTP error");
                }
                Err(e) => {
                    tracing::warn!(user = %job.username, error = %e.without_url(), "push notification request failed")
                }
            }

            retry = retry.saturating_add(1);
            if retry > 24 {
                let _ = tokio::fs::remove_file(&job.path).await;
                tracing::error!(user = %job.username, "push notification gave up after retries");
                record_delivery_failure(&self.inner.pool).await;
                return;
            }
        }
    }
}

struct PersistentJob {
    path: PathBuf,
    username: String,
    token: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push_stats_snapshot;
    use crate::store::upsert_device_token;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn disabled_push_discards_recovered_jobs_without_sending() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let job = dir.path().join("pending");
        std::fs::write(&job, "alice\n0\ntoken").unwrap();
        // An invalid destination must never be reached while push is off.
        chatmail_db::set_setting(
            &pool,
            chatmail_db::settings_keys::PUSH_NOTIFY_URL,
            "invalid",
        )
        .await
        .unwrap();
        let n = PushNotifier::new(pool, dir.path().to_owned(), None);
        n.requeue_persistent().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !n.inner.pending.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!job.exists());
    }

    #[tokio::test]
    async fn coalesces_recovered_and_live_jobs_until_completion() {
        let _guard = crate::stats::test_lock().await;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(250)))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        for name in ["one", "two"] {
            std::fs::write(dir.path().join(name), "alice\n0\ntoken").unwrap();
        }
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let n = PushNotifier::new(pool, dir.path().to_owned(), Some(server.uri()));
        n.requeue_persistent().await;
        n.requeue_persistent().await;
        n.new_message_for_user("alice", &["token".into(), "other".into()])
            .await;
        n.new_message_for_user("bob", &["token".into()]).await;
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
        for expected in [3, 4] {
            if expected == 4 {
                n.new_message_for_user("alice", &["token".into()]).await;
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while !n.inner.pending.is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(server.received_requests().await.unwrap().len(), expected);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn successful_delivery_increments_push_stats() {
        let _guard = crate::stats::test_lock().await;
        crate::stats::reset_for_test();

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/notify"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let pool = chatmail_db::init_memory_db().await.unwrap();
        upsert_device_token(&pool, "alice@test", "device-token-1")
            .await
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let notify_url = format!("{}/notify", server.uri());
        let notifier = PushNotifier::new(pool, dir.path().to_path_buf(), Some(notify_url));

        let before = push_stats_snapshot();
        notifier.notify_inbound("alice@test");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(push_stats_snapshot(), before + 1);
    }

    #[tokio::test]
    async fn hydrated_token_cache_record_and_410_eviction() {
        let _guard = crate::stats::test_lock().await;
        crate::stats::reset_for_test();

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/notify"))
            .respond_with(ResponseTemplate::new(410))
            .mount(&server)
            .await;

        let pool = chatmail_db::init_memory_db().await.unwrap();
        upsert_device_token(&pool, "alice@test", "stale-tok-1")
            .await
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let notify_url = format!("{}/notify", server.uri());
        let notifier = PushNotifier::new(pool.clone(), dir.path().to_path_buf(), Some(notify_url));
        notifier.hydrate().await.unwrap();

        // Hydrated cache contains alice's token; unknown user hits zero-DB fast path.
        assert!(notifier.inner.token_cache.contains_key("alice@test"));
        assert!(!notifier.inner.token_cache.contains_key("bob@test"));

        // `record_device_token` updates the in-memory cache immediately.
        notifier.record_device_token("bob@test", "bob-tok-1");
        assert!(notifier
            .inner
            .token_cache
            .get("bob@test")
            .is_some_and(|v| v.as_ref() == ["bob-tok-1"]));

        // 410 Gone evicts alice's stale token from both SQLite and in-memory cache.
        notifier.notify_inbound("alice@test");
        for _ in 0..40 {
            if notifier.inner.pending.is_empty()
                && !notifier.inner.token_cache.contains_key("alice@test")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            !notifier.inner.token_cache.contains_key("alice@test"),
            "410 Gone must evict token from in-memory cache"
        );
        let remaining = list_device_tokens(&pool, "alice@test").await.unwrap();
        assert!(
            remaining.is_empty(),
            "410 Gone must delete token from SQLite"
        );
    }
}
