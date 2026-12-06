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

//! Admin notices — prefer native Delta Chat send via `notices@`, else PGP/MIME.
//!
//! When `MADMAIL_NOTICES_DC_URL` points at the local notices-dc HTTP API
//! (e.g. `http://127.0.0.1:17925`), POST delivers through the running
//! `notices@` account so encryption matches SecureJoin contacts. Fallback is
//! PGP/MIME into maildir (`recipient_key` / Autocrypt / WKD). Plaintext via
//! `force_plaintext` is invisible in Delta Chat on chatmail.

use serde::Deserialize;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc2822;
use time::OffsetDateTime;

use chatmail_db::passwords;
use chatmail_pgp::build_pgp_mime_message;
use chatmail_storage::write_blob;
use chatmail_types::address_domain;

use super::keys::key_coverage;
use super::notice_keys::resolve_recipient_cert;
use super::{status_storage::db_err, AdminResult};
use crate::AdminState;

/// Base URL for the notices@ Delta Chat helper (`madmail-notices-dc.service`).
fn notices_dc_base_url() -> Option<String> {
    let u = std::env::var("MADMAIL_NOTICES_DC_URL").unwrap_or_default();
    let u = u.trim().trim_end_matches('/').to_string();
    if u.is_empty() {
        None
    } else {
        Some(u)
    }
}

async fn notices_dc_get_status(base: &str) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(format!("{base}/v1/status"))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let body = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("notices-dc status json: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "notices-dc status HTTP {status}: {body}"
        ));
    }
    Ok(body)
}

async fn notices_dc_send(base: &str, subject: &str, body: &str, recipient: &str) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let mut payload = json!({
        "subject": subject,
        "body": body,
    });
    if !recipient.trim().is_empty() {
        payload["recipient"] = json!(recipient.trim());
    }
    let resp = client
        .post(format!("{base}/v1/send"))
        .json(&payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let body = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("notices-dc send json: {e}"))?;
    if !status.is_success() {
        return Err(format!("notices-dc send HTTP {status}: {body}"));
    }
    Ok(body)
}

#[derive(Deserialize)]
struct NoticeRequest {
    subject: String,
    body: String,
    #[serde(default)]
    recipient: String,
    /// Optional armored OpenPGP public key or Autocrypt keydata for the recipient.
    #[serde(default)]
    recipient_key: String,
    /// Deliver unencrypted RFC5322 (not shown in Delta Chat on chatmail).
    #[serde(default)]
    force_plaintext: bool,
}

/// Domain for `admin@domain` and Message-ID host (from recipient or first account).
fn resolve_mail_domain(recipient: &str, users: &[String]) -> String {
    if !recipient.is_empty() {
        if let Some(d) = address_domain(recipient) {
            return d;
        }
    }
    for u in users {
        if let Some(d) = address_domain(u) {
            return d;
        }
    }
    "localhost".into()
}

fn normalize_recipient(recipient: &str, domain: &str) -> String {
    let recipient = recipient.trim();
    if recipient.is_empty() {
        return String::new();
    }
    if recipient.contains('@') {
        recipient.to_string()
    } else {
        format!("{recipient}@{domain}")
    }
}

fn build_inner_notice_body(_subject: &str, body: &str) -> Vec<u8> {
    let mut body_text = body.to_string();
    if !body_text.ends_with('\n') {
        body_text.push('\n');
    }
    format!(
        "Content-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: 8bit\r\n\
         \r\n\
         {body_text}"
    )
    .into_bytes()
}

fn build_envelope_headers(from: &str, to: &str, subject: &str, domain: &str) -> String {
    let msg_id = uuid::Uuid::new_v4();
    let date = OffsetDateTime::now_utc()
        .format(&Rfc2822)
        .unwrap_or_else(|_| OffsetDateTime::now_utc().to_string());
    let id_host = domain.trim_matches(|c| c == '[' || c == ']');
    format!(
        "From: Admin <{from}>\r\n\
         To: {to}\r\n\
         Subject: {subject}\r\n\
         Date: {date}\r\n\
         Message-ID: <{msg_id}@{id_host}>\r\n\
         Chat-Version: 1.0"
    )
}

fn build_plaintext_notice(
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
    domain: &str,
) -> Vec<u8> {
    let mut body_text = body.to_string();
    if !body_text.ends_with('\n') {
        body_text.push('\n');
    }
    let envelope = build_envelope_headers(from, to, subject, domain);
    format!(
        "{envelope}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         MIME-Version: 1.0\r\n\
         \r\n\
         {body_text}"
    )
    .into_bytes()
}

async fn deliver_notice(st: &AdminState, to: &str, raw: &[u8]) -> Result<(), String> {
    st.app
        .check_quota(to, raw.len() as u64, "admin.notice")
        .map_err(|e| e.to_string())?;
    let msg_id = uuid::Uuid::new_v4().to_string();
    write_blob(&st.app.mailbox_store, to, &msg_id, raw)
        .await
        .map_err(|e| e.to_string())?;
    st.app.quota.record_write(to, raw.len() as u64);
    st.app.events.notify_new_message(to, &msg_id);
    st.app
        .notify_inbound_push(&st.pool, "notice@localhost", to)
        .await;
    Ok(())
}

struct NoticeBuild<'a> {
    st: &'a AdminState,
    sender: &'a str,
    rcpt: &'a str,
    subject: &'a str,
    body: &'a str,
    domain: &'a str,
    explicit_key: Option<&'a str>,
    force_plaintext: bool,
}

async fn build_notice_for_recipient(p: NoticeBuild<'_>) -> Result<(Vec<u8>, &'static str), String> {
    if p.force_plaintext {
        return Ok((
            build_plaintext_notice(p.sender, p.rcpt, p.subject, p.body, p.domain),
            "plaintext",
        ));
    }

    let (cert, source) = resolve_recipient_cert(p.st, p.rcpt, p.explicit_key).await?;
    let envelope = build_envelope_headers(p.sender, p.rcpt, p.subject, p.domain);
    let inner = build_inner_notice_body(p.subject, p.body);
    let raw = build_pgp_mime_message(&envelope, &inner, &cert)?;
    Ok((raw, source))
}

pub async fn notice(st: &AdminState, method: &str, body: &Value) -> AdminResult {
    match method {
        "GET" => {
            let users = passwords::list_users(&st.pool).await.map_err(db_err)?;
            let domain = resolve_mail_domain("", &users);
            let (total_users, with_keys, without_keys) = key_coverage(st).await?;
            let notices_addr = format!("notices@{domain}");
            let from = if passwords::user_exists(&st.pool, &notices_addr)
                .await
                .unwrap_or(false)
            {
                notices_addr
            } else {
                format!("admin@{domain}")
            };

            if let Some(base) = notices_dc_base_url() {
                match notices_dc_get_status(&base).await {
                    Ok(dc) => {
                        let ready = dc
                            .get("contacts_ready")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        return Ok((
                            200,
                            Some(json!({
                                "total_users": total_users,
                                "with_keys": with_keys,
                                "without_keys": without_keys,
                                "contacts_ready": ready,
                                "domain": domain,
                                "from": dc.get("from").cloned().unwrap_or(json!(from)),
                                "delivery": "deltachat",
                                "invite_page": "/notices.html",
                                "note": "Notices are sent by the notices@ Delta Chat account (native e2e). Empty recipient = all SecureJoined contacts. Users must open /notices.html once. PGP/MIME fallback remains when MADMAIL_NOTICES_DC_URL is unset or recipient_key/force_plaintext is set.",
                            })),
                        ));
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "notices-dc status unavailable; reporting PGP mode");
                    }
                }
            }

            Ok((
                200,
                Some(json!({
                    "total_users": total_users,
                    "with_keys": with_keys,
                    "without_keys": without_keys,
                    "domain": domain,
                    "from": from,
                    "delivery": "encrypted",
                    "invite_page": "/notices.html",
                    "note": "Notices are PGP/MIME-encrypted to each recipient public key. Users without a stored key should open /notices.html once and SecureJoin the official notices contact so their public key can be stored. Manage keys via /admin/keys or WKD. Plaintext requires force_plaintext=true and is not shown in Delta Chat on chatmail.",
                })),
            ))
        }
        "POST" => {
            let req: NoticeRequest = serde_json::from_value(body.clone())
                .map_err(|e| (400, format!("invalid request body: {e}")))?;
            if req.subject.trim().is_empty() {
                return Err((400, "subject is required".into()));
            }
            if req.body.trim().is_empty() {
                return Err((400, "body is required".into()));
            }

            let all_users = passwords::list_users(&st.pool).await.map_err(db_err)?;
            let domain = resolve_mail_domain(&req.recipient, &all_users);

            // Preferred path: native send via notices@ Delta Chat account.
            let use_dc = notices_dc_base_url().is_some()
                && req.recipient_key.trim().is_empty()
                && !req.force_plaintext;
            if let Some(base) = notices_dc_base_url().filter(|_| use_dc) {
                let rcpt = if req.recipient.trim().is_empty() {
                    String::new()
                } else {
                    normalize_recipient(&req.recipient, &domain)
                };
                match notices_dc_send(&base, &req.subject, &req.body, &rcpt).await {
                    Ok(mut resp) => {
                        if resp.get("delivery").is_none() {
                            resp["delivery"] = json!("deltachat");
                        }
                        return Ok((200, Some(resp)));
                    }
                    Err(e) => {
                        return Ok((
                            200,
                            Some(json!({
                                "sent": 0,
                                "failed": 1,
                                "encrypted": 0,
                                "plaintext": 0,
                                "delivery": "deltachat",
                                "errors": [e],
                            })),
                        ));
                    }
                }
            }

            // Prefer notices@ when that mailbox exists so SecureJoin with the
            // official notice identity lands admin broadcasts in the same chat.
            // Fall back to reserved admin@ From header (not a login account).
            let notices_addr = format!("notices@{domain}");
            let sender = if passwords::user_exists(&st.pool, &notices_addr)
                .await
                .unwrap_or(false)
            {
                notices_addr
            } else {
                format!("admin@{domain}")
            };

            let recipients: Vec<String> = if req.recipient.trim().is_empty() {
                all_users
            } else {
                vec![normalize_recipient(&req.recipient, &domain)]
            };

            if recipients.is_empty() {
                return Err((400, "no recipients found".into()));
            }

            if !req.recipient_key.trim().is_empty() && recipients.len() != 1 {
                return Err((
                    400,
                    "recipient_key is only valid with a single recipient".into(),
                ));
            }

            let explicit_key = if req.recipient_key.trim().is_empty() {
                None
            } else {
                Some(req.recipient_key.as_str())
            };

            let mut sent = 0i32;
            let mut failed = 0i32;
            let mut encrypted = 0i32;
            let mut plaintext = 0i32;
            let mut errors: Vec<String> = Vec::new();

            for rcpt in recipients {
                match build_notice_for_recipient(NoticeBuild {
                    st,
                    sender: &sender,
                    rcpt: &rcpt,
                    subject: &req.subject,
                    body: &req.body,
                    domain: &domain,
                    explicit_key,
                    force_plaintext: req.force_plaintext,
                })
                .await
                {
                    Ok((raw, source)) => match deliver_notice(st, &rcpt, &raw).await {
                        Ok(()) => {
                            sent += 1;
                            if source == "plaintext" {
                                plaintext += 1;
                            } else {
                                encrypted += 1;
                            }
                        }
                        Err(e) => {
                            failed += 1;
                            errors.push(format!("{rcpt}: {e}"));
                        }
                    },
                    Err(e) => {
                        failed += 1;
                        errors.push(format!("{rcpt}: {e}"));
                    }
                }
            }

            // Always 200 with counts so hosted admin.madmail.chat can show
            // sent/failed without treating a total miss as a transport error.
            let status = 200;
            let mut resp = json!({
                "sent": sent,
                "failed": failed,
                "encrypted": encrypted,
                "plaintext": plaintext,
                "delivery": if plaintext > 0 { "plaintext" } else { "encrypted" },
            });
            if !errors.is_empty() {
                resp["errors"] = json!(errors);
            }
            if plaintext > 0 {
                resp["warnings"] =
                    json!(["plaintext notices are not shown in Delta Chat on chatmail servers"]);
            }
            Ok((status, Some(resp)))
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

    #[test]
    fn resolve_mail_domain_prefers_recipient() {
        let domain = resolve_mail_domain("alice@mail.example.org", &[]);
        assert_eq!(domain, "mail.example.org");
    }

    #[test]
    fn resolve_mail_domain_falls_back_to_first_user() {
        let users = vec!["bob@chat.example".into(), "carol@other.example".into()];
        let domain = resolve_mail_domain("", &users);
        assert_eq!(domain, "chat.example");
    }

    #[test]
    fn resolve_mail_domain_defaults_to_localhost() {
        assert_eq!(resolve_mail_domain("", &[]), "localhost");
    }

    #[test]
    fn normalize_recipient_empty_returns_empty() {
        assert_eq!(normalize_recipient("  ", "example.org"), "");
    }

    #[test]
    fn normalize_recipient_keeps_full_address() {
        assert_eq!(
            normalize_recipient("user@domain.test", "example.org"),
            "user@domain.test"
        );
    }

    #[test]
    fn normalize_recipient_appends_domain_to_localpart() {
        assert_eq!(
            normalize_recipient("alice", "example.org"),
            "alice@example.org"
        );
    }

    #[test]
    fn build_plaintext_notice_includes_headers_and_body() {
        let raw = build_plaintext_notice(
            "admin@example.org",
            "user@example.org",
            "Maintenance",
            "Server reboot tonight",
            "example.org",
        );
        let text = String::from_utf8(raw).unwrap();
        assert!(text.contains("From: Admin <admin@example.org>"));
        assert!(text.contains("To: user@example.org"));
        assert!(text.contains("Subject: Maintenance"));
        assert!(text.contains("Chat-Version: 1.0"));
        assert!(text.contains("Content-Type: text/plain; charset=utf-8"));
        assert!(text.contains("Server reboot tonight\n"));
    }

    #[tokio::test]
    async fn get_notice_reports_user_count_and_encrypted_delivery() {
        let (st, _dir) = test_admin_state().await;
        passwords::create_user(&st.pool, "alice@example.org", "hash")
            .await
            .unwrap();
        passwords::create_user(&st.pool, "bob@example.org", "hash")
            .await
            .unwrap();
        let key = test_cert_armored("alice@example.org");
        chatmail_db::upsert_autocrypt_peer(
            &st.pool,
            "alice@example.org",
            &chatmail_pgp::cert_to_autocrypt_keydata(
                &chatmail_pgp::cert_from_public_key(key.as_bytes()).unwrap(),
            )
            .unwrap(),
        )
        .await
        .unwrap();

        let (status, body) = notice(&st, "GET", &json!({})).await.unwrap();
        assert_eq!(status, 200);
        let body = body.unwrap();
        assert_eq!(body["total_users"], 2);
        assert_eq!(body["with_keys"], 1);
        assert_eq!(body["without_keys"], 1);
        assert_eq!(body["domain"], "example.org");
        assert_eq!(body["delivery"], "encrypted");
    }

    #[tokio::test]
    async fn post_rejects_missing_subject_or_body() {
        let (st, _dir) = test_admin_state().await;

        let err = notice(&st, "POST", &json!({ "subject": "  ", "body": "hello" }))
            .await
            .unwrap_err();
        assert_eq!(err.0, 400);
        assert!(err.1.contains("subject"));

        let err = notice(&st, "POST", &json!({ "subject": "hi", "body": "  " }))
            .await
            .unwrap_err();
        assert_eq!(err.0, 400);
        assert!(err.1.contains("body"));
    }

    #[tokio::test]
    async fn post_rejects_broadcast_when_no_users_exist() {
        let (st, _dir) = test_admin_state().await;
        let err = notice(&st, "POST", &json!({ "subject": "Hi", "body": "Everyone" }))
            .await
            .unwrap_err();
        assert_eq!(err.0, 400);
        assert!(err.1.contains("no recipients"));
    }

    #[tokio::test]
    async fn post_encrypted_with_recipient_key() {
        let (st, _dir) = test_admin_state().await;
        passwords::create_user(&st.pool, "alice@example.org", "hash")
            .await
            .unwrap();
        let key = test_cert_armored("bob@example.org");

        let (status, body) = notice(
            &st,
            "POST",
            &json!({
                "subject": "Notice",
                "body": "Hello",
                "recipient": "bob@example.org",
                "recipient_key": key,
            }),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);
        let body = body.unwrap();
        assert_eq!(body["sent"], 1);
        assert_eq!(body["encrypted"], 1);
        assert_eq!(body["plaintext"], 0);
    }

    #[tokio::test]
    async fn post_without_key_fails_unless_force_plaintext() {
        let (st, _dir) = test_admin_state().await;
        passwords::create_user(&st.pool, "alice@example.org", "hash")
            .await
            .unwrap();

        let (status, body) = notice(
            &st,
            "POST",
            &json!({
                "subject": "Notice",
                "body": "Hello",
                "recipient": "bob@example.org"
            }),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);
        let body = body.unwrap();
        assert_eq!(body["sent"], 0);
        assert_eq!(body["failed"], 1);

        let (status, body) = notice(
            &st,
            "POST",
            &json!({
                "subject": "Notice",
                "body": "Hello",
                "recipient": "bob@example.org",
                "force_plaintext": true,
            }),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);
        let body = body.unwrap();
        assert_eq!(body["sent"], 1);
        assert_eq!(body["plaintext"], 1);
        assert!(!body["warnings"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn post_normalizes_localpart_recipient_with_domain() {
        let (st, _dir) = test_admin_state().await;
        passwords::create_user(&st.pool, "alice@example.org", "hash")
            .await
            .unwrap();
        let key = test_cert_armored("bob@example.org");

        let (status, body) = notice(
            &st,
            "POST",
            &json!({
                "subject": "Notice",
                "body": "Hello",
                "recipient": "bob",
                "recipient_key": key,
            }),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body.unwrap()["sent"], 1);
    }

    #[tokio::test]
    async fn unsupported_method_returns_405() {
        let (st, _dir) = test_admin_state().await;
        let err = notice(&st, "PATCH", &json!({})).await.unwrap_err();
        assert_eq!(err.0, 405);
        assert!(err.1.contains("PATCH"));
    }
}
