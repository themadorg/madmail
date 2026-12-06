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

//! `/admin/keys` — manage public OpenPGP / Autocrypt peers for encrypted notices.
//!
//! Only public key material is stored (`autocrypt_peers`). Private keys never
//! touch the server.

use std::collections::HashSet;

use chatmail_db::{
    delete_autocrypt_peer, list_autocrypt_peers, normalize_addr, passwords, upsert_autocrypt_peer,
};
use chatmail_pgp::{
    cert_from_autocrypt_keydata, cert_from_public_key, cert_to_autocrypt_keydata,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{status_storage::db_err, AdminResult};
use crate::AdminState;

#[derive(Deserialize)]
struct KeyBody {
    addr: String,
    #[serde(default)]
    key: String,
}

/// Counts of password users that do / do not have a stored Autocrypt peer.
pub async fn key_coverage(st: &AdminState) -> Result<(usize, usize, usize), (u16, String)> {
    let users = passwords::list_users(&st.pool).await.map_err(db_err)?;
    let peers = list_autocrypt_peers(&st.pool).await.map_err(db_err)?;
    let peer_addrs: HashSet<String> = peers
        .into_iter()
        .map(|(addr, _)| normalize_addr(&addr))
        .collect();
    let total = users.len();
    let with_keys = users
        .iter()
        .filter(|u| peer_addrs.contains(&normalize_addr(u)))
        .count();
    Ok((total, with_keys, total.saturating_sub(with_keys)))
}

fn normalize_key_addr(raw: &str, mail_domain: &str) -> Result<String, (u16, String)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err((400, "addr is required".into()));
    }
    let addr = if raw.contains('@') {
        normalize_addr(raw)
    } else if mail_domain.is_empty() {
        return Err((400, "addr must be a full email address".into()));
    } else {
        normalize_addr(&format!("{raw}@{mail_domain}"))
    };
    if !addr.contains('@') || addr.starts_with('@') || addr.ends_with('@') {
        return Err((400, "invalid addr".into()));
    }
    Ok(addr)
}

fn parse_public_key_to_keydata(key: &str) -> Result<String, (u16, String)> {
    let key = key.trim();
    if key.is_empty() {
        return Err((400, "key is required".into()));
    }
    let cert = cert_from_public_key(key.as_bytes())
        .or_else(|_| cert_from_autocrypt_keydata(key))
        .map_err(|e| (400, format!("invalid public key: {e}")))?;
    cert_to_autocrypt_keydata(&cert).map_err(|e| (400, format!("invalid public key: {e}")))
}

pub async fn keys(st: &AdminState, method: &str, body: &Value) -> AdminResult {
    match method {
        "GET" => {
            let (total_users, with_keys, without_keys) = key_coverage(st).await?;
            let peers = list_autocrypt_peers(&st.pool).await.map_err(db_err)?;
            let keys: Vec<Value> = peers
                .into_iter()
                .map(|(addr, updated_at)| {
                    json!({
                        "addr": addr,
                        "updated_at": updated_at,
                    })
                })
                .collect();
            Ok((
                200,
                Some(json!({
                    "total_users": total_users,
                    "with_keys": with_keys,
                    "without_keys": without_keys,
                    "keys": keys,
                    "invite_path": "/.well-known/openpgpkey",
                })),
            ))
        }
        "POST" => {
            let req: KeyBody = serde_json::from_value(body.clone())
                .map_err(|e| (400, format!("invalid request body: {e}")))?;
            let addr = normalize_key_addr(&req.addr, &st.mail_domain)?;
            let keydata = parse_public_key_to_keydata(&req.key)?;
            upsert_autocrypt_peer(&st.pool, &addr, &keydata)
                .await
                .map_err(db_err)?;
            Ok((
                200,
                Some(json!({
                    "ok": true,
                    "addr": addr,
                })),
            ))
        }
        "DELETE" => {
            let req: KeyBody = serde_json::from_value(body.clone())
                .map_err(|e| (400, format!("invalid request body: {e}")))?;
            let addr = normalize_key_addr(&req.addr, &st.mail_domain)?;
            let removed = delete_autocrypt_peer(&st.pool, &addr)
                .await
                .map_err(db_err)?;
            if !removed {
                return Err((404, format!("no stored key for {addr}")));
            }
            Ok((
                200,
                Some(json!({
                    "ok": true,
                    "addr": addr,
                    "deleted": true,
                })),
            ))
        }
        _ => Err((405, format!("method {method} not allowed"))),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chatmail_config::AppConfig;
    use chatmail_db::{init_memory_db, passwords, seed_install_defaults};
    use chatmail_state::AppState;
    use sequoia_openpgp::armor::{Kind, Writer};
    use sequoia_openpgp::cert::prelude::*;
    use sequoia_openpgp::serialize::Serialize;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::AdminState;

    async fn test_admin_state() -> (AdminState, TempDir) {
        let pool = init_memory_db().await.unwrap();
        seed_install_defaults(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(AppState::with_quota_and_message_limit(
            dir.path(),
            chatmail_config::DEFAULT_QUOTA_BYTES,
            &AppConfig::default(),
            pool.clone(),
        ));
        app.hydrate(&pool, &AppConfig::default()).await.unwrap();
        let st = AdminState::new(
            pool,
            app,
            AppConfig::default(),
            dir.path().to_path_buf(),
            "example.org".into(),
            "secret-token-01234567890123456789012345678901".into(),
            None,
        );
        (st, dir)
    }

    fn test_cert_armored(uid: &str) -> String {
        let (cert, _) = CertBuilder::general_purpose(Some(uid)).generate().unwrap();
        let mut armored = Vec::new();
        {
            let mut w = Writer::new(&mut armored, Kind::PublicKey).unwrap();
            cert.serialize(&mut w).unwrap();
            w.finalize().unwrap();
        }
        String::from_utf8(armored).unwrap()
    }

    #[tokio::test]
    async fn get_keys_reports_coverage_and_peer_list() {
        let (st, _dir) = test_admin_state().await;
        passwords::create_user(&st.pool, "alice@example.org", "hash")
            .await
            .unwrap();
        passwords::create_user(&st.pool, "bob@example.org", "hash")
            .await
            .unwrap();
        let key = test_cert_armored("alice@example.org");
        let (status, _) = keys(
            &st,
            "POST",
            &json!({ "addr": "alice@example.org", "key": key }),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);

        let (status, body) = keys(&st, "GET", &json!({})).await.unwrap();
        assert_eq!(status, 200);
        let body = body.unwrap();
        assert_eq!(body["total_users"], 2);
        assert_eq!(body["with_keys"], 1);
        assert_eq!(body["without_keys"], 1);
        assert_eq!(body["keys"].as_array().unwrap().len(), 1);
        assert_eq!(body["keys"][0]["addr"], "alice@example.org");
        assert_eq!(body["invite_path"], "/.well-known/openpgpkey");
    }

    #[tokio::test]
    async fn post_and_delete_key_roundtrip() {
        let (st, _dir) = test_admin_state().await;
        let key = test_cert_armored("carol@example.org");

        let (status, body) = keys(
            &st,
            "POST",
            &json!({ "addr": "carol", "key": key }),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body.unwrap()["addr"], "carol@example.org");

        let err = keys(&st, "DELETE", &json!({ "addr": "nobody@example.org" }))
            .await
            .unwrap_err();
        assert_eq!(err.0, 404);

        let (status, body) = keys(
            &st,
            "DELETE",
            &json!({ "addr": "carol@example.org" }),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body.unwrap()["deleted"], true);
    }

    #[tokio::test]
    async fn post_rejects_invalid_key() {
        let (st, _dir) = test_admin_state().await;
        let err = keys(
            &st,
            "POST",
            &json!({ "addr": "alice@example.org", "key": "not-a-key" }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, 400);
        assert!(err.1.contains("invalid public key"));
    }
}
