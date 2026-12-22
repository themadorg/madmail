// Copyright (C) 2026 themadorg
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Operator-provisioned Web Push subscriptions, separate from opaque IMAP tokens.
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use chatmail_db::{get_setting, passwords::get_user_hash, set_setting, DbPool};
use chatmail_types::{ChatmailError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};
use web_push_native::{
    jwt_simple::algorithms::{ECDSAP256PublicKeyLike, ES256KeyPair},
    p256::PublicKey,
    WebPushBuilder,
};

const SETTING: &str = "__UNIFIED_PUSH__";

#[derive(Clone, Deserialize, Serialize)]
pub struct Subscription {
    endpoint: String,
    keys: Keys,
}

#[derive(Clone, Deserialize, Serialize)]
struct Keys {
    p256dh: String,
    auth: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Entry {
    subscription: Subscription,
    account_binding: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Config {
    enabled: bool,
    contact: String,
    origin: String,
    private_key: String,
    entries: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Configure {
        contact: String,
        origin: String,
    },
    Enable,
    Disable,
    Add {
        mailbox: String,
        subscription: Subscription,
    },
    Remove {
        mailbox: String,
    },
}

fn invalid() -> ChatmailError {
    ChatmailError::config("Invalid UnifiedPush settings or subscription")
}

fn https(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw).map_err(|_| invalid())?;
    if raw.len() > 4096
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || url.scheme() != "https"
        || url.host_str().is_none()
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

impl Subscription {
    fn builder(&self, origin: &str) -> Result<WebPushBuilder> {
        let url = https(&self.endpoint)?;
        if url.origin().ascii_serialization() != origin
            || self.keys.p256dh.len() != 87
            || self.keys.auth.len() != 22
        {
            return Err(invalid());
        }
        let public = B64.decode(&self.keys.p256dh).map_err(|_| invalid())?;
        let auth = B64.decode(&self.keys.auth).map_err(|_| invalid())?;
        Ok(WebPushBuilder::new(
            url.as_str().parse().map_err(|_| invalid())?,
            PublicKey::from_sec1_bytes(&public).map_err(|_| invalid())?,
            auth.try_into().map_err(|_| invalid())?,
        )
        .with_valid_duration(Duration::from_secs(300)))
    }
}

impl Config {
    fn key(&self) -> Result<ES256KeyPair> {
        ES256KeyPair::from_bytes(&B64.decode(&self.private_key).map_err(|_| invalid())?)
            .map_err(|_| invalid())
    }

    fn snapshot(&self) -> Value {
        let public = self
            .key()
            .ok()
            .map(|k| B64.encode(k.public_key().public_key().to_bytes_uncompressed()));
        json!({"enabled":self.enabled,"origin":self.origin,"contact":self.contact,"public_key":public,
            "mailboxes":self.entries.keys().collect::<Vec<_>>()})
    }
}

async fn binding(pool: &DbPool, mailbox: &str) -> Result<String> {
    if !mailbox.contains('@') || mailbox.starts_with("__") {
        return Err(invalid());
    }
    let hash = get_user_hash(pool, mailbox)
        .await?
        .ok_or_else(|| ChatmailError::config("Unknown mailbox"))?;
    Ok(B64.encode(Sha256::digest(hash.as_bytes())))
}

pub struct UnifiedPush {
    pool: DbPool,
    config: RwLock<Arc<Config>>,
    writes: Mutex<()>,
    client: reqwest::Client,
    pending: dashmap::DashSet<String>,
    slots: Arc<Semaphore>,
}

impl UnifiedPush {
    pub fn new(pool: DbPool) -> Self {
        Self {
            pool,
            config: Default::default(),
            writes: Mutex::new(()),
            client: reqwest::Client::builder()
                .https_only(true)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .expect("Web Push client"),
            pending: Default::default(),
            slots: Arc::new(Semaphore::new(32)),
        }
    }

    fn current(&self) -> Arc<Config> {
        self.config.read().expect("UnifiedPush config").clone()
    }

    pub async fn hydrate(&self) -> Result<()> {
        let _guard = self.writes.lock().await;
        if let Some(raw) = get_setting(&self.pool, SETTING).await? {
            let config: Config = serde_json::from_str(&raw).map_err(|_| invalid())?;
            config.key()?;
            *self.config.write().expect("UnifiedPush config") = Arc::new(config);
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Value {
        self.current().snapshot()
    }

    pub async fn update(&self, change: Change) -> Result<Value> {
        let _guard = self.writes.lock().await;
        let mut next = (*self.current()).clone();
        match change {
            Change::Configure { contact, origin } => {
                let url = https(&origin)?;
                if url.path() != "/"
                    || url.query().is_some()
                    || contact.len() > 254
                    || !contact.contains('@')
                    || contact.chars().any(|c| {
                        c.is_whitespace() || c.is_control() || matches!(c, ':' | '?' | '#' | '/')
                    })
                {
                    return Err(invalid());
                }
                let origin = url.origin().ascii_serialization();
                if next.origin != origin && !next.entries.is_empty() {
                    return Err(ChatmailError::config(
                        "Remove subscriptions before changing the push service",
                    ));
                }
                next.origin = origin;
                next.contact = contact;
                if next.private_key.is_empty() {
                    next.private_key = B64.encode(ES256KeyPair::generate().to_bytes());
                }
            }
            Change::Enable => {
                next.key()?;
                next.enabled = true;
            }
            Change::Disable => {
                next.key()?;
                next.enabled = false;
            }
            Change::Add {
                mailbox,
                subscription,
            } => {
                subscription.builder(&next.origin)?;
                if next.entries.len() >= 256 && !next.entries.contains_key(&mailbox) {
                    return Err(ChatmailError::config("Subscription limit reached"));
                }
                let account_binding = binding(&self.pool, &mailbox).await?;
                next.entries.insert(
                    mailbox,
                    Entry {
                        subscription,
                        account_binding,
                    },
                );
            }
            Change::Remove { mailbox } => {
                if next.entries.remove(&mailbox).is_none() {
                    return Err(invalid());
                }
            }
        }
        let raw = serde_json::to_string(&next).map_err(|_| invalid())?;
        set_setting(&self.pool, SETTING, &raw).await?;
        *self.config.write().expect("UnifiedPush config") = Arc::new(next);
        Ok(self.snapshot())
    }

    pub fn notify(self: &Arc<Self>, mailbox: &str) {
        let config = self.current();
        if !config.enabled || !config.entries.contains_key(mailbox) {
            return;
        }
        if !self.pending.insert(mailbox.to_owned()) {
            return;
        }
        let service = self.clone();
        let mailbox = mailbox.to_owned();
        tokio::spawn(async move {
            // Bound active requests without dropping the tail of a group delivery.
            if let Ok(_permit) = service.slots.acquire().await {
                if Arc::ptr_eq(&config, &service.current()) {
                    let _ = service.send(&mailbox, false).await;
                }
            }
            service.pending.remove(&mailbox);
        });
    }

    /// A test is explicit and allowed before automatic delivery is enabled.
    pub async fn send(&self, mailbox: &str, test: bool) -> Result<u16> {
        let config = self.current();
        if !test && !config.enabled {
            return Err(invalid());
        }
        let entry = config.entries.get(mailbox).ok_or_else(invalid)?;
        if binding(&self.pool, mailbox).await? != entry.account_binding
            || !Arc::ptr_eq(&config, &self.current())
        {
            return Err(invalid());
        }
        let request = self.request(&config, entry)?;
        let response = self.client.execute(request).await.map_err(|_| invalid())?;
        Ok(response.status().as_u16())
    }

    fn request(&self, config: &Config, entry: &Entry) -> Result<reqwest::Request> {
        let request = entry
            .subscription
            .builder(&config.origin)?
            .with_vapid(&config.key()?, &format!("mailto:{}", config.contact))
            .build("ping")
            .map_err(|_| invalid())?;
        let (parts, body) = request.into_parts();
        self.client
            .post(parts.uri.to_string())
            .headers(parts.headers)
            .body(body)
            .build()
            .map_err(|_| invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn encrypted_request_redaction_persistence_and_revocation() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let service = UnifiedPush::new(pool.clone());
        assert_eq!(service.snapshot()["enabled"], false);
        assert!(service.update(Change::Enable).await.is_err());
        let state = service
            .update(Change::Configure {
                origin: "https://push.example.org".into(),
                contact: "ops@example.org".into(),
            })
            .await
            .unwrap();
        let mailbox = "alice@example.org".to_string();
        let subscription = Subscription {
            endpoint: "https://push.example.org/private-path".into(),
            keys: Keys {
                p256dh: state["public_key"].as_str().unwrap().into(),
                auth: B64.encode([17u8; 16]),
            },
        };
        let add = || Change::Add {
            mailbox: mailbox.clone(),
            subscription: subscription.clone(),
        };
        assert!(service.update(add()).await.is_err());
        chatmail_db::passwords::create_user(&pool, &mailbox, "first")
            .await
            .unwrap();
        service.update(add()).await.unwrap();
        assert!(service.send(&mailbox, false).await.is_err());
        let view = service.update(Change::Enable).await.unwrap();
        let restored = UnifiedPush::new(pool.clone());
        restored.hydrate().await.unwrap();
        assert_eq!(view, restored.snapshot());
        let cfg = restored.current();
        for secret in [
            &cfg.private_key,
            &subscription.keys.auth,
            &subscription.endpoint,
            &cfg.entries[&mailbox].account_binding,
        ] {
            assert!(!view.to_string().contains(secret));
        }
        let request = restored.request(&cfg, &cfg.entries[&mailbox]).unwrap();
        assert_eq!(request.headers()["content-encoding"], "aes128gcm");
        assert_eq!(request.headers()["ttl"], "300");
        assert!(request.headers()["authorization"]
            .to_str()
            .unwrap()
            .starts_with("vapid t="));
        assert_eq!(request.url().as_str(), subscription.endpoint);
        let body = request.body().unwrap().as_bytes().unwrap();
        assert!(body.len() > 80);
        assert!(!body.windows(4).any(|s| s == b"ping"));
        chatmail_db::passwords::create_user(&pool, &mailbox, "changed")
            .await
            .unwrap();
        assert!(restored.send(&mailbox, false).await.is_err());
        restored.update(Change::Remove { mailbox }).await.unwrap();
        assert_eq!(restored.snapshot()["mailboxes"], json!([]));
    }

    #[test]
    fn reject_untrusted_endpoints_and_bad_keys() {
        for raw in [
            "http://push.example.org",
            "https://user:pass@push.example.org",
            "https://push.example.org/#x",
            "https://push.example.org:9000",
        ] {
            assert!(https(raw).is_err());
        }
        let mut sub = Subscription {
            endpoint: "https://other.example.org/sub".into(),
            keys: Keys {
                p256dh: B64.encode(
                    ES256KeyPair::generate()
                        .public_key()
                        .public_key()
                        .to_bytes_uncompressed(),
                ),
                auth: B64.encode([9u8; 16]),
            },
        };
        assert!(sub.builder("https://push.example.org").is_err());
        sub.endpoint = "https://push.example.org/sub".into();
        assert!(sub.builder("https://push.example.org").is_ok());
        sub.keys.auth.clear();
        assert!(sub.builder("https://push.example.org").is_err());
    }
}
