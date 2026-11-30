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

#![allow(clippy::field_reassign_with_default)]

use std::sync::Arc;

use chatmail_config::AppConfig;
use chatmail_config::{DEFAULT_MAX_FEDERATION_BYTES, DEFAULT_MAX_MESSAGE_BYTES};
use chatmail_db::{
    get_bool_setting, get_setting, init_memory_db, message_stats_snapshot, record_smtp_accepted,
    seed_install_defaults, settings_keys,
};
use chatmail_push::{push_stats_snapshot, record_successful_delivery};
use chatmail_state::{AppState, PolicyMode, ReloadRequest, ReloadScope};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::mpsc;

use crate::resources;
use crate::AdminState;

async fn test_state(token: &str, file_config: AppConfig) -> (AdminState, TempDir) {
    let pool = init_memory_db().await.unwrap();
    seed_install_defaults(&pool).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(AppState::with_quota_and_message_limit(
        dir.path(),
        chatmail_config::DEFAULT_QUOTA_BYTES,
        &file_config,
        pool.clone(),
    ));
    app.hydrate(&pool, &file_config).await.unwrap();
    let st = AdminState::new(
        pool,
        app,
        file_config,
        dir.path().to_path_buf(),
        "example.org".into(),
        token.to_string(),
        None,
    );
    (st, dir)
}

#[tokio::test]
async fn p9_shadowsocks_not_configured() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (_, body) = resources::dispatch(&st, "GET", "/admin/services/shadowsocks", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        body.unwrap().get("status").and_then(|v| v.as_str()),
        Some("disabled")
    );
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/services/shadowsocks",
        &json!({ "action": "enable" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
    assert!(err.1.contains("not configured"));
}

#[tokio::test]
async fn p9_shadowsocks_configured_toggle() {
    let mut cfg = AppConfig::default();
    cfg.ss_addr = Some("0.0.0.0:8388".into());
    cfg.ss_password = Some("test-pass".into());
    cfg.ss_cipher = Some("aes-128-gcm".into());
    let (st, _dir) = test_state("secret-token-01234567890123456789012345678901", cfg).await;

    let (_, body) = resources::dispatch(&st, "GET", "/admin/services/shadowsocks", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        body.unwrap().get("status").and_then(|v| v.as_str()),
        Some("enabled")
    );

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/services/shadowsocks",
        &json!({ "action": "disable" }),
    )
    .await
    .unwrap();
    assert_eq!(
        body.unwrap().get("status").and_then(|v| v.as_str()),
        Some("disabled")
    );
}

#[tokio::test]
async fn p9_push_service_toggle() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;

    let (_, body) = resources::dispatch(&st, "GET", "/admin/services/push", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("status").and_then(|v| v.as_str()),
        Some("disabled")
    );
    assert_eq!(body.get("mode").and_then(|v| v.as_str()), Some("off"));
    assert!(body
        .get("successful_notifications")
        .and_then(|v| v.as_i64())
        .is_some());

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/services/push",
        &json!({ "action": "auto" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(body.get("status").and_then(|v| v.as_str()), Some("enabled"));
    assert_eq!(body.get("mode").and_then(|v| v.as_str()), Some("auto"));

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/services/push",
        &json!({ "action": "disable" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("status").and_then(|v| v.as_str()),
        Some("disabled")
    );
    assert_eq!(body.get("mode").and_then(|v| v.as_str()), Some("off"));
    assert_eq!(
        body.get("restart_required").and_then(|v| v.as_bool()),
        Some(true)
    );

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/services/push",
        &json!({ "action": "auto" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(body.get("status").and_then(|v| v.as_str()), Some("enabled"));
    assert_eq!(body.get("mode").and_then(|v| v.as_str()), Some("auto"));
}

#[tokio::test]
async fn p9_status_push_stats() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let before = push_stats_snapshot();
    record_successful_delivery();
    record_successful_delivery();
    record_successful_delivery();

    let (_, body) = resources::dispatch(&st, "GET", "/admin/status", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    let push = body.get("push").expect("push block");
    assert_eq!(push.get("enabled").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        push.get("successful_notifications")
            .and_then(|v| v.as_i64()),
        Some(before + 3)
    );
    assert_eq!(push_stats_snapshot(), before + 3);
}

#[tokio::test]
async fn p9_status_message_counters() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    record_smtp_accepted(false);
    record_smtp_accepted(true);

    let (_, body) = resources::dispatch(&st, "GET", "/admin/status", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(body.get("sent_messages").and_then(|v| v.as_i64()), Some(2));
    assert_eq!(
        body.get("received_messages").and_then(|v| v.as_i64()),
        Some(1)
    );
    assert_eq!(message_stats_snapshot().0, 2);
}

#[tokio::test]
async fn p9_dkim_get_creates_key_for_dns_domain() {
    let (st, dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (status, body) = resources::dispatch(&st, "GET", "/admin/dkim", &json!({}))
        .await
        .unwrap();
    assert_eq!(status, 200);
    let body = body.unwrap();
    assert_eq!(body["selector"], "default");
    assert_eq!(body["domain"], "example.org");
    assert_eq!(body["dns_fqdn"], "default._domainkey.example.org");
    assert_eq!(body["publishable"], true);
    assert_eq!(body["generated"], true);
    assert_eq!(body["key_present"], true);
    let txt = body["txt"].as_str().expect("txt");
    assert!(txt.starts_with("v=DKIM1; k=rsa; p="), "{txt}");
    assert!(dir.path().join("dkim/default.private").is_file());

    let (status, body) = resources::dispatch(&st, "GET", "/admin/dkim", &json!({}))
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(body.unwrap()["generated"], false);

    let err = resources::dispatch(&st, "POST", "/admin/dkim", &json!({}))
        .await
        .unwrap_err();
    assert_eq!(err.0, 405);
}

#[tokio::test]
async fn p9_dkim_get_skips_ip_literal_domain() {
    let pool = init_memory_db().await.unwrap();
    seed_install_defaults(&pool).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file_config = AppConfig::default();
    let app = Arc::new(AppState::with_quota_and_message_limit(
        dir.path(),
        chatmail_config::DEFAULT_QUOTA_BYTES,
        &file_config,
        pool.clone(),
    ));
    app.hydrate(&pool, &file_config).await.unwrap();
    let st = AdminState::new(
        pool,
        app,
        file_config,
        dir.path().to_path_buf(),
        "203.0.113.50".into(),
        "secret-token-01234567890123456789012345678901".into(),
        None,
    );
    let (status, body) = resources::dispatch(&st, "GET", "/admin/dkim", &json!({}))
        .await
        .unwrap();
    assert_eq!(status, 200);
    let body = body.unwrap();
    assert_eq!(body["publishable"], false);
    assert_eq!(body["generated"], false);
    assert!(body["txt"].is_null());
    assert!(body["reason"].as_str().unwrap().contains("IP literal"));
    assert!(!dir.path().join("dkim/default.private").is_file());
}

#[tokio::test]
async fn p9_dkim_check_skips_ip_literal() {
    let pool = init_memory_db().await.unwrap();
    seed_install_defaults(&pool).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file_config = AppConfig::default();
    let app = Arc::new(AppState::with_quota_and_message_limit(
        dir.path(),
        chatmail_config::DEFAULT_QUOTA_BYTES,
        &file_config,
        pool.clone(),
    ));
    app.hydrate(&pool, &file_config).await.unwrap();
    let st = AdminState::new(
        pool,
        app,
        file_config,
        dir.path().to_path_buf(),
        "203.0.113.50".into(),
        "secret-token-01234567890123456789012345678901".into(),
        None,
    );
    let (status, body) = resources::dispatch(&st, "GET", "/admin/dkim/check", &json!({}))
        .await
        .unwrap();
    assert_eq!(status, 200);
    let body = body.unwrap();
    assert_eq!(body["checked"], false);
    assert_eq!(body["matched"], false);
}

#[tokio::test]
async fn p9_dkim_status_does_not_create_key() {
    let (st, dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (status, body) = resources::dispatch(&st, "GET", "/admin/dkim/status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status, 200);
    let body = body.unwrap();
    assert_eq!(body["key_present"], false);
    assert_eq!(body["dns_checked"], false);
    assert!(!dir.path().join("dkim/default.private").is_file());
}

#[tokio::test]
async fn p9_admin_status_get() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (status, body) = resources::dispatch(&st, "GET", "/admin/status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert!(body.unwrap().get("version").is_some());
}

#[tokio::test]
async fn p9_admin_overview_get() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (status, body) = resources::dispatch(&st, "GET", "/admin/overview", &json!({}))
        .await
        .unwrap();
    assert_eq!(status, 200);
    let body = body.unwrap();
    assert!(body.get("version").is_some());
    assert!(body.get("users").is_some());
    assert!(body.get("uptime").is_some());
    assert!(body.get("disk").is_some());
    assert!(body.get("tokens").is_some());
    assert!(body.get("sent_messages").is_some());
    assert!(body.get("imap").is_some());
    assert!(body.get("turn").is_some());
    assert!(body.get("shadowsocks").is_some());
    assert_eq!(
        body.get("tokens")
            .and_then(|v| v.get("total"))
            .and_then(|v| v.as_i64()),
        Some(0)
    );
    assert!(body.get("settings").is_some());
}

#[tokio::test]
async fn p9_ss_ws_and_grpc_transports_disabled() {
    let mut cfg = AppConfig::default();
    cfg.ss_addr = Some("0.0.0.0:8388".into());
    cfg.ss_password = Some("pw".into());
    let (st, _dir) = test_state("secret-token-01234567890123456789012345678901", cfg).await;

    for path in ["/admin/services/ss_ws", "/admin/services/ss_grpc"] {
        let (_, body) = resources::dispatch(&st, "GET", path, &json!({}))
            .await
            .unwrap();
        assert_eq!(
            body.unwrap().get("status").and_then(|v| v.as_str()),
            Some("disabled")
        );
        let err = resources::dispatch(&st, "POST", path, &json!({ "action": "enable" }))
            .await
            .unwrap_err();
        assert_eq!(err.0, 400);
    }

    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("ss_ws_enabled").and_then(|v| v.as_str()),
        Some("disabled")
    );
    assert_eq!(
        body.get("ss_grpc_enabled").and_then(|v| v.as_str()),
        Some("disabled")
    );
}

#[tokio::test]
async fn p9_all_settings_includes_shadowsocks_url_field() {
    let mut cfg = AppConfig::default();
    cfg.ss_addr = Some("0.0.0.0:8388".into());
    cfg.ss_password = Some("pw".into());
    let (st, _dir) = test_state("secret-token-01234567890123456789012345678901", cfg).await;
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("ss_enabled").and_then(|v| v.as_str()),
        Some("enabled")
    );
    assert!(body
        .get("shadowsocks_url")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.starts_with("ss://")));
}

#[tokio::test]
async fn admin_message_size_get_put_delete() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;

    let (_, body) = resources::dispatch(&st, "GET", "/admin/message-size", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("effective_bytes").and_then(|v| v.as_u64()),
        Some(100 * 1024 * 1024)
    );
    assert_eq!(body.get("effective").and_then(|v| v.as_str()), Some("100M"));

    let (_, body) =
        resources::dispatch(&st, "PUT", "/admin/message-size", &json!({ "size": "64M" }))
            .await
            .unwrap();
    assert_eq!(
        body.unwrap()
            .get("effective_bytes")
            .and_then(|v| v.as_u64()),
        Some(64 * 1024 * 1024)
    );
    assert_eq!(st.app.message_size.effective(), 64 * 1024 * 1024);

    let (_, body) = resources::dispatch(&st, "DELETE", "/admin/message-size", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        body.unwrap()
            .get("effective_bytes")
            .and_then(|v| v.as_u64()),
        Some(DEFAULT_MAX_MESSAGE_BYTES)
    );
}

#[tokio::test]
async fn admin_message_size_put_rejects_invalid() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let err = resources::dispatch(
        &st,
        "PUT",
        "/admin/message-size",
        &json!({ "size": "not-a-size" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
}

#[tokio::test]
async fn admin_federation_size_get_put_delete() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;

    let (_, body) = resources::dispatch(&st, "GET", "/admin/federation-size", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("effective_bytes").and_then(|v| v.as_u64()),
        Some(DEFAULT_MAX_FEDERATION_BYTES)
    );
    assert_eq!(body.get("effective").and_then(|v| v.as_str()), Some("70M"));

    let (_, body) = resources::dispatch(
        &st,
        "PUT",
        "/admin/federation-size",
        &json!({ "size": "64M" }),
    )
    .await
    .unwrap();
    assert_eq!(
        body.unwrap()
            .get("effective_bytes")
            .and_then(|v| v.as_u64()),
        Some(64 * 1024 * 1024)
    );
    assert_eq!(st.app.federation_size.effective(), 64 * 1024 * 1024);

    let (_, body) = resources::dispatch(&st, "DELETE", "/admin/federation-size", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        body.unwrap()
            .get("effective_bytes")
            .and_then(|v| v.as_u64()),
        Some(DEFAULT_MAX_FEDERATION_BYTES)
    );
}

#[tokio::test]
async fn admin_federation_settings_includes_size() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings/federation", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("federation_size_effective_bytes")
            .and_then(|v| v.as_u64()),
        Some(DEFAULT_MAX_FEDERATION_BYTES)
    );
    assert_eq!(
        body.get("max_federation_size").and_then(|v| v.as_str()),
        Some("70M")
    );
    assert_eq!(
        body.pointer("/transports/https").and_then(|v| v.as_str()),
        Some("allow")
    );
}

#[tokio::test]
async fn admin_federation_transport_block_updates_cache() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (status, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/federation",
        &json!({ "transports": { "http": "block", "smtp": "block" } }),
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    let body = body.unwrap();
    assert_eq!(
        body.pointer("/transports/https").and_then(|v| v.as_str()),
        Some("allow")
    );
    assert_eq!(
        body.pointer("/transports/http").and_then(|v| v.as_str()),
        Some("block")
    );
    assert_eq!(
        body.pointer("/transports/smtp").and_then(|v| v.as_str()),
        Some("block")
    );
    let live = st.app.federation_transport.get();
    assert!(live.https);
    assert!(!live.http);
    assert!(!live.smtp);

    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/federation",
        &json!({ "transports": { "https": "sometimes" } }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);

    // A 400 must leave policy, enabled and transports untouched, even when other
    // fields or other transports in the same body are valid.
    let before = resources::dispatch(&st, "GET", "/admin/settings/federation", &json!({}))
        .await
        .unwrap()
        .1
        .unwrap();
    for bad in [
        json!({ "policy": "REJECT", "enabled": true, "transports": { "smtp": "nope" } }),
        json!({ "transports": { "http": "allow", "smtp": "nope" } }),
        // A bad policy is a 400 (not a 500) and must not let valid fields through.
        json!({ "policy": "MAYBE", "enabled": true, "transports": { "http": "allow" } }),
        json!({ "policy": "MAYBE", "enabled": true }),
        json!({ "policy": "REJECT", "enabled": true, "domain": "evil.test" }),
        json!({ "enabled": true, "domain": "a@b", "transports": { "smtp": "block" } }),
        json!({ "enabled": true, "domain": "evil.test", "transports": { "smtp": "nope" } }),
        json!({ "enabled": true, "domain": "  ", "transports": { "smtp": "block" } }),
    ] {
        let err = resources::dispatch(&st, "POST", "/admin/settings/federation", &bad)
            .await
            .unwrap_err();
        assert_eq!(err.0, 400, "{bad}");
        let after = resources::dispatch(&st, "GET", "/admin/settings/federation", &json!({}))
            .await
            .unwrap()
            .1
            .unwrap();
        assert_eq!(after.get("policy"), before.get("policy"), "{bad}");
        assert_eq!(after.get("enabled"), before.get("enabled"), "{bad}");
        assert_eq!(after.get("transports"), before.get("transports"), "{bad}");
        assert_eq!(
            after.get("transport_overrides"),
            before.get("transport_overrides"),
            "{bad}"
        );
        assert_eq!(st.app.federation_transport.get(), live, "{bad}");
        assert!(st.app.federation_transport.overrides().is_empty(), "{bad}");
        assert_eq!(
            st.app.federation_policy.global_mode(),
            PolicyMode::from_label(before["policy"].as_str().unwrap()),
            "{bad}"
        );
    }
}

#[tokio::test]
async fn admin_federation_transport_domain_override_updates_cache() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (status, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/federation",
        &json!({
            "domain": "Evil.TEST",
            "transports": { "https": "block", "http": "block", "smtp": "block" }
        }),
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    let body = body.unwrap();
    assert_eq!(
        body.pointer("/transports/https").and_then(|v| v.as_str()),
        Some("allow")
    );
    let overrides = body
        .get("transport_overrides")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(overrides.len(), 1);
    assert_eq!(
        overrides[0].get("domain").and_then(|v| v.as_str()),
        Some("evil.test")
    );
    assert_eq!(
        overrides[0].get("smtp").and_then(|v| v.as_str()),
        Some("block")
    );
    assert!(st.app.federation_transport.get().any_allowed());
    assert!(!st
        .app
        .federation_transport
        .effective("evil.test")
        .any_allowed());

    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/federation",
        &json!({ "domain": "evil.test", "transports": { "http": "inherit" } }),
    )
    .await;
    assert!(err.is_ok());
    assert!(st.app.federation_transport.effective("evil.test").http);
    assert!(!st.app.federation_transport.effective("evil.test").smtp);

    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/federation",
        &json!({ "transports": { "http": "inherit" } }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
    assert!(!st.app.federation_transport.effective("evil.test").smtp);

    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/federation",
        &json!({ "domain": "evil.test" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
}

#[tokio::test]
async fn admin_federation_corrupt_overrides_row_saves_nothing() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let key = chatmail_db::settings_keys::FEDERATION_TRANSPORT_DOMAINS;
    chatmail_db::set_setting(&st.pool, key, "[1,2]")
        .await
        .unwrap();
    let before = resources::dispatch(&st, "GET", "/admin/settings/federation", &json!({}))
        .await
        .unwrap()
        .1
        .unwrap();
    let mode_before = st.app.federation_policy.global_mode();
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/federation",
        &json!({
            "enabled": true,
            "policy": "REJECT",
            "domain": "evil.test",
            "transports": { "smtp": "block" }
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400, "{}", err.1);
    assert!(err.1.contains("corrupt"), "{}", err.1);
    let after = resources::dispatch(&st, "GET", "/admin/settings/federation", &json!({}))
        .await
        .unwrap()
        .1
        .unwrap();
    assert_eq!(after.get("enabled"), before.get("enabled"));
    assert_eq!(after.get("policy"), before.get("policy"));
    assert_eq!(after.get("transports"), before.get("transports"));
    assert_eq!(st.app.federation_policy.global_mode(), mode_before);
    assert_eq!(
        chatmail_db::get_setting(&st.pool, key)
            .await
            .unwrap()
            .as_deref(),
        Some("[1,2]")
    );
    assert!(st.app.federation_transport.overrides().is_empty());
}

#[tokio::test]
async fn admin_settings_max_federation_size_updates_effective() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    resources::dispatch(
        &st,
        "POST",
        "/admin/settings/max_federation_size",
        &json!({ "action": "set", "value": "55M" }),
    )
    .await
    .unwrap();
    assert_eq!(st.app.federation_size.effective(), 55 * 1024 * 1024);
}

#[tokio::test]
async fn admin_settings_appendlimit_updates_effective() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    resources::dispatch(
        &st,
        "POST",
        "/admin/settings/appendlimit",
        &json!({ "action": "set", "value": "10M" }),
    )
    .await
    .unwrap();
    assert_eq!(st.app.message_size.effective(), 10 * 1024 * 1024);
}

/// P12-UT21: the toggle flips the live flag, not just a DB row — the listener
/// reads the flag per connection, so this is what makes it apply without a restart.
#[tokio::test]
async fn admin_shared_port_toggle_updates_live_flags() {
    let config = AppConfig {
        alpn_imap: Some("imap".into()),
        ..Default::default()
    };
    let (st, _dir) = test_state("secret-token-01234567890123456789012345678901", config).await;
    assert!(st.app.shared_port.imap(), "directive is the default");
    assert!(!st.app.shared_port.smtp());

    let (code, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/shared_port_imap",
        &json!({ "action": "disable" }),
    )
    .await
    .unwrap();
    assert_eq!(code, 200);
    assert_eq!(body.unwrap()["status"], "disabled");
    assert!(!st.app.shared_port.imap(), "disable must apply live");

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/shared_port_smtp",
        &json!({ "action": "enable" }),
    )
    .await
    .unwrap();
    assert_eq!(body.unwrap()["status"], "enabled");
    assert!(st.app.shared_port.smtp(), "enable must apply live");
    assert!(!st.app.shared_port.imap(), "protocols stay independent");

    // Survives a rehydrate: the override was persisted, not only set in memory.
    st.app.shared_port.set_imap(true);
    st.app.hydrate(&st.pool, &st.file_config).await.unwrap();
    assert!(!st.app.shared_port.imap(), "DB override wins after reload");
    assert!(st.app.shared_port.smtp());
}

/// P12-UT22: with no `chatmail` block the HTTPS port is a plain listener, so the
/// reply must say a restart is needed rather than imply the switch took effect.
#[tokio::test]
async fn admin_shared_port_reports_restart_when_demux_inactive() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings/shared_port_imap", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(body["status"], "disabled");
    assert_eq!(body["restart_required"], json!(true));

    st.app.shared_port.set_demux_active(true);
    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/shared_port_imap",
        &json!({ "action": "enable" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(body["status"], "enabled");
    assert!(
        body.get("restart_required").is_none(),
        "a running demux applies the change live"
    );
}

#[tokio::test]
async fn p9_federation_silent_dismiss_crud() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;

    let (_, body) = resources::dispatch(&st, "GET", "/admin/federation/silent-dismiss", &json!({}))
        .await
        .unwrap();
    assert_eq!(body.unwrap().get("total").and_then(|v| v.as_u64()), Some(0));

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/federation/silent-dismiss",
        &json!({ "domain": "a.com" }),
    )
    .await
    .unwrap();
    assert_eq!(body.unwrap().get("total").and_then(|v| v.as_u64()), Some(1));

    assert!(st
        .app
        .federation_silent_dismiss
        .is_dismissed("user@a.com", &["local.test".into()]));

    let (_, body) = resources::dispatch(
        &st,
        "DELETE",
        "/admin/federation/silent-dismiss",
        &json!({ "domain": "a.com" }),
    )
    .await
    .unwrap();
    assert_eq!(
        body.unwrap().get("remaining").and_then(|v| v.as_u64()),
        Some(0)
    );
}

#[tokio::test]
async fn p9_admin_web_path_set_enables_and_reloads() {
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
    let (reload_tx, mut reload_rx) = mpsc::channel::<ReloadRequest>(1);
    tokio::spawn(async move {
        if let Some(req) = reload_rx.recv().await {
            assert_eq!(req.scope, ReloadScope::HttpRoutes);
            if let Some(done) = req.done {
                let _ = done.send(Ok(()));
            }
        }
    });
    let st = AdminState::new(
        pool.clone(),
        app,
        AppConfig::default(),
        dir.path().to_path_buf(),
        "example.org".into(),
        "secret-token-01234567890123456789012345678901".into(),
        Some(reload_tx),
    );

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/admin_web_path",
        &json!({ "action": "set", "value": "/xxx" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(body.get("value").and_then(|v| v.as_str()), Some("/xxx"));
    assert_eq!(
        body.get("restart_required").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert!(
        get_bool_setting(&pool, settings_keys::ADMIN_WEB_ENABLED, false)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn admin_path_new_is_rejected_before_it_is_saved() {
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
        pool.clone(),
        app,
        AppConfig::default(),
        dir.path().to_path_buf(),
        "example.org".into(),
        "secret-token-01234567890123456789012345678901".into(),
        None,
    );
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/admin_path",
        &json!({ "action": "set", "value": "/new" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
    assert!(err.1.contains("existing POST route"), "{}", err.1);
    assert!(get_setting(&pool, settings_keys::ADMIN_PATH)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn admin_path_set_persists_and_asks_for_an_http_remount() {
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
    let (reload_tx, mut reload_rx) = mpsc::channel::<ReloadRequest>(2);
    tokio::spawn(async move {
        while let Some(req) = reload_rx.recv().await {
            assert_eq!(req.scope, ReloadScope::HttpRoutes);
            if let Some(done) = req.done {
                let _ = done.send(Ok(()));
            }
        }
    });
    let st = AdminState::new(
        pool.clone(),
        app,
        AppConfig::default(),
        dir.path().to_path_buf(),
        "example.org".into(),
        "secret-token-01234567890123456789012345678901".into(),
        Some(reload_tx),
    );

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/admin_path",
        &json!({ "action": "set", "value": "/api/secret" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("value").and_then(|v| v.as_str()),
        Some("/api/secret")
    );
    assert_eq!(body.get("applied").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(
        body.get("restart_required").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert_eq!(
        get_setting(&pool, settings_keys::ADMIN_PATH)
            .await
            .unwrap()
            .as_deref(),
        Some("/api/secret")
    );

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/admin_path",
        &json!({ "action": "reset" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("value").and_then(|v| v.as_str()),
        Some("/api/admin")
    );
    assert_eq!(body.get("is_set").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(body.get("applied").and_then(|v| v.as_bool()), Some(true));
    assert!(get_setting(&pool, settings_keys::ADMIN_PATH)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn turn_relay_port_settings_in_all_settings_snapshot() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("turn_relay_port_min")
            .and_then(|v| v.get("value"))
            .and_then(|v| v.as_str()),
        Some("49152")
    );
    assert_eq!(
        body.get("turn_relay_port_max")
            .and_then(|v| v.get("value"))
            .and_then(|v| v.as_str()),
        Some("65535")
    );
}

#[tokio::test]
async fn turn_relay_port_settings_set_get_reset() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/turn_relay_port_min",
        &json!({ "action": "set", "value": "55000" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(body.get("value").and_then(|v| v.as_str()), Some("55000"));
    assert_eq!(
        body.get("restart_required").and_then(|v| v.as_bool()),
        Some(true)
    );

    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/turn_relay_port_max",
        &json!({ "action": "set", "value": "55010" }),
    )
    .await
    .unwrap();
    assert_eq!(
        body.unwrap().get("value").and_then(|v| v.as_str()),
        Some("55010")
    );

    let (_, body) = resources::dispatch(
        &st,
        "GET",
        "/admin/settings/turn_relay_port_min",
        &json!({}),
    )
    .await
    .unwrap();
    assert_eq!(
        body.unwrap().get("value").and_then(|v| v.as_str()),
        Some("55000")
    );

    resources::dispatch(
        &st,
        "POST",
        "/admin/settings/turn_relay_port_min",
        &json!({ "action": "reset" }),
    )
    .await
    .unwrap();
    let (_, body) = resources::dispatch(
        &st,
        "GET",
        "/admin/settings/turn_relay_port_min",
        &json!({}),
    )
    .await
    .unwrap();
    assert_eq!(
        body.unwrap().get("is_set").and_then(|v| v.as_bool()),
        Some(false)
    );
}

#[tokio::test]
async fn turn_relay_port_settings_reject_min_above_max() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    resources::dispatch(
        &st,
        "POST",
        "/admin/settings/turn_relay_port_max",
        &json!({ "action": "set", "value": "50000" }),
    )
    .await
    .unwrap();
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/turn_relay_port_min",
        &json!({ "action": "set", "value": "60000" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
    assert!(err.1.contains("must be <="));
}

#[tokio::test]
async fn turn_relay_port_settings_reject_control_port_in_range() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/turn_relay_port_min",
        &json!({ "action": "set", "value": "3000" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
    assert!(err.1.contains("3478"));
}

#[tokio::test]
async fn webmail_dev_enable_without_origin_sets_services_only() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/services/webmail_dev",
        &json!({ "action": "enable" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(body.get("status").and_then(|v| v.as_str()), Some("enabled"));
    assert_eq!(
        body.get("browser_access_enabled").and_then(|v| v.as_bool()),
        Some(true)
    );
}

#[tokio::test]
async fn webmail_dev_disable_turns_off_services() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    resources::dispatch(
        &st,
        "POST",
        "/admin/services/webmail_dev",
        &json!({ "action": "enable" }),
    )
    .await
    .unwrap();
    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/services/webmail_dev",
        &json!({ "action": "disable" }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body.get("status").and_then(|v| v.as_str()),
        Some("disabled")
    );
    assert_eq!(
        body.get("browser_access_enabled").and_then(|v| v.as_bool()),
        Some(false)
    );
}

#[tokio::test]
async fn webmail_dev_enable_sets_services_and_cors() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let (_, body) = resources::dispatch(
        &st,
        "POST",
        "/admin/services/webmail_dev",
        &json!({
            "action": "enable",
            "origin": "http://127.0.0.1:5173"
        }),
    )
    .await
    .unwrap();
    let body = body.unwrap();
    assert_eq!(body.get("status").and_then(|v| v.as_str()), Some("enabled"));
    assert_eq!(
        body.get("webimap_enabled").and_then(|v| v.as_str()),
        Some("enabled")
    );
    assert_eq!(
        body.get("websmtp_enabled").and_then(|v| v.as_str()),
        Some("enabled")
    );
    assert_eq!(
        body.get("cors_origins").and_then(|v| v.as_str()),
        Some("http://127.0.0.1:5173")
    );
}

#[tokio::test]
async fn p9_auth_gate_bearer() {
    use std::collections::HashMap;
    let gate = crate::auth::AuthGate::new("secret-token-01234567890123456789012345678901".into());
    let mut ok = HashMap::new();
    ok.insert(
        "Authorization".into(),
        "Bearer secret-token-01234567890123456789012345678901".into(),
    );
    assert!(gate.authenticate(&ok, "127.0.0.1"));
    let mut bad = HashMap::new();
    bad.insert("Authorization".into(), "Bearer wrong".into());
    assert!(!gate.authenticate(&bad, "127.0.0.1"));
}

#[tokio::test]
async fn deployment_policy_metadata_and_compound_write_guard() {
    let (mut st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let mut policy = chatmail_config::SettingsPolicy::default();
    policy
        .insert(
            "admin_web_enabled",
            "false",
            "environment:CHATMAIL_ADMIN_WEB_ENABLED",
        )
        .unwrap();
    policy
        .insert("max_message_size", "10M", "file:madmail.conf")
        .unwrap();
    st.pool = st.pool.clone().with_policy(policy);
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/admin_web_path",
        &json!({"action":"set", "value":"/new-panel"}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 409);
    assert!(chatmail_db::settings::get_stored_setting(
        &st.pool,
        chatmail_db::settings_keys::ADMIN_WEB_PATH
    )
    .await
    .unwrap()
    .is_none());
    let before = chatmail_db::settings::get_stored_setting(
        &st.pool,
        chatmail_db::settings_keys::APPENDLIMIT,
    )
    .await
    .unwrap();
    let err = resources::dispatch(&st, "PUT", "/admin/message-size", &json!({"size":"20M"}))
        .await
        .unwrap_err();
    assert_eq!(err.0, 409);
    assert_eq!(
        before,
        chatmail_db::settings::get_stored_setting(
            &st.pool,
            chatmail_db::settings_keys::APPENDLIMIT
        )
        .await
        .unwrap()
    );
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(
        body["configuration_sources"]["admin_web_enabled"]["locked"],
        true
    );
    assert_eq!(
        body["configuration_sources"]["admin_web_enabled"]["source"],
        "environment:CHATMAIL_ADMIN_WEB_ENABLED"
    );
    assert_eq!(body["admin_web_enabled"], "disabled");
}

#[tokio::test]
async fn invalid_admin_paths_do_not_enable_or_persist() {
    let (st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let long_path = format!("/{}", "a".repeat(253));
    for path in [
        "/panel+1",
        &long_path,
        "/",
        "/api/admin",
        "/api/admin/child",
        "/bad/{capture}",
        "/bad?query=yes",
    ] {
        let err = resources::dispatch(
            &st,
            "POST",
            "/admin/settings/admin_web_path",
            &json!({"action":"set", "value":path}),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, 400, "{path}");
    }
    assert!(
        chatmail_db::get_setting(&st.pool, chatmail_db::settings_keys::ADMIN_WEB_ENABLED)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        chatmail_db::get_setting(&st.pool, chatmail_db::settings_keys::ADMIN_WEB_PATH)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn websocket_bridge_config_fallback_and_api_override() {
    for configured in [false, true] {
        let cfg = AppConfig {
            websocket_bridge_enabled: configured,
            ..Default::default()
        };
        let (st, _dir) = test_state("secret-token-01234567890123456789012345678901", cfg).await;
        let (_, body) =
            resources::dispatch(&st, "GET", "/admin/services/websocket_bridge", &json!({}))
                .await
                .unwrap();
        assert_eq!(
            body.unwrap()["status"],
            if configured { "enabled" } else { "disabled" }
        );
        for (action, expected) in [("enable", "enabled"), ("disable", "disabled")] {
            resources::dispatch(
                &st,
                "POST",
                "/admin/services/websocket_bridge",
                &json!({"action":action}),
            )
            .await
            .unwrap();
            let (_, body) = resources::dispatch(&st, "GET", "/admin/settings", &json!({}))
                .await
                .unwrap();
            assert_eq!(body.unwrap()["websocket_bridge_enabled"], expected);
        }
        assert!(resources::dispatch(
            &st,
            "POST",
            "/admin/services/websocket_bridge",
            &json!({"action":"invalid"})
        )
        .await
        .is_err());
    }
}

#[tokio::test]
async fn contact_sharing_config_fallback_api_override_and_auth() {
    let token = "secret-token-01234567890123456789012345678901";
    for configured in [false, true] {
        let cfg = AppConfig {
            enable_contact_sharing: configured,
            ..Default::default()
        };
        let (st, _dir) = test_state(token, cfg).await;
        let (_, body) =
            resources::dispatch(&st, "GET", "/admin/services/contact_sharing", &json!({}))
                .await
                .unwrap();
        let body = body.unwrap();
        let expected = if configured { "enabled" } else { "disabled" };
        assert_eq!(body["status"], expected);
        assert_eq!(body["enabled"], configured);
        assert_eq!(body["source"], "config");
        assert_eq!(body["config_enabled"], configured);
        assert_eq!(body["reload_required"], false);
        assert_eq!(body["file_change_requires_restart"], true);

        let denied = admin_rpc(&st, None, "POST", "enable").await;
        assert_eq!(denied["status"], 401);
        assert_eq!(denied["error"], "unauthorized");
        assert!(
            chatmail_db::get_setting(&st.pool, settings_keys::CONTACT_SHARING_ENABLED)
                .await
                .unwrap()
                .is_none()
        );

        let wrong = admin_rpc(&st, Some("Bearer wrong-token"), "POST", "enable").await;
        assert_eq!(wrong["status"], 401);
        assert!(
            chatmail_db::get_setting(&st.pool, settings_keys::CONTACT_SHARING_ENABLED)
                .await
                .unwrap()
                .is_none()
        );

        let disabled = admin_rpc(&st, Some(&format!("Bearer {token}")), "POST", "disable").await;
        assert_eq!(disabled["status"], 200);
        assert_eq!(disabled["body"]["status"], "disabled");
        assert_eq!(disabled["body"]["source"], "database");
        assert_eq!(disabled["body"]["config_enabled"], configured);
        assert_eq!(disabled["body"]["reload_required"], false);
        assert_eq!(disabled["body"]["file_change_requires_restart"], false);
        assert_eq!(disabled["resource"], "/admin/services/contact_sharing");

        let (_, snapshot) = resources::dispatch(&st, "GET", "/admin/settings", &json!({}))
            .await
            .unwrap();
        assert_eq!(snapshot.unwrap()["contact_sharing_enabled"], "disabled");

        resources::dispatch(
            &st,
            "POST",
            "/admin/services/contact_sharing",
            &json!({"action":"enable"}),
        )
        .await
        .unwrap();
        let (_, body) =
            resources::dispatch(&st, "GET", "/admin/services/contact_sharing", &json!({}))
                .await
                .unwrap();
        let body = body.unwrap();
        assert_eq!(body["status"], "enabled");
        assert_eq!(body["source"], "database");
        assert_eq!(body["config_enabled"], configured);

        let err = resources::dispatch(
            &st,
            "POST",
            "/admin/services/contact_sharing",
            &json!({"action":"invalid"}),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, 400);
        let err = resources::dispatch(&st, "DELETE", "/admin/services/contact_sharing", &json!({}))
            .await
            .unwrap_err();
        assert_eq!(err.0, 405);
    }
}

async fn admin_rpc(
    st: &AdminState,
    authorization: Option<&str>,
    method: &str,
    action: &str,
) -> serde_json::Value {
    use axum::response::IntoResponse;

    let mut headers = serde_json::Map::new();
    if let Some(authorization) = authorization {
        headers.insert(
            "Authorization".into(),
            serde_json::Value::String(authorization.to_string()),
        );
    }
    let raw = serde_json::to_vec(&json!({
        "method": method,
        "resource": "/admin/services/contact_sharing",
        "headers": headers,
        "body": {"action": action},
    }))
    .unwrap();
    let response = crate::handler::admin_handler(
        axum::extract::State(st.clone()),
        axum::http::HeaderMap::new(),
        axum::body::Bytes::from(raw),
    )
    .await
    .into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// `is_set` reports a stored row only; a protected value with no row is not "set".
#[tokio::test]
async fn protected_setting_without_row_is_not_reported_as_set() {
    let (mut st, _dir) = test_state(
        "secret-token-01234567890123456789012345678901",
        AppConfig::default(),
    )
    .await;
    let mut policy = chatmail_config::SettingsPolicy::default();
    policy
        .insert("smtp_port", "2525", "file:/etc/madmail/madmail.conf")
        .unwrap();
    st.pool = st.pool.clone().with_policy(policy);
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings/smtp_port", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(body["value"], "2525");
    assert_eq!(body["is_set"], false);
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings", &json!({}))
        .await
        .unwrap();
    let body = body.unwrap();
    assert_eq!(body["smtp_port"]["value"], "2525");
    assert_eq!(body["smtp_port"]["is_set"], false);
    assert_eq!(body["configuration_sources"]["smtp_port"]["locked"], true);
    assert_eq!(
        body["configuration_sources"]["smtp_port"]["database_value_present"],
        false
    );
    // An unprotected key with a stored row is still reported as set.
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/smtp_port",
        &json!({"action":"set", "value":"2526"}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 409);
    resources::dispatch(
        &st,
        "POST",
        "/admin/settings/imap_port",
        &json!({"action":"set", "value":"1143"}),
    )
    .await
    .unwrap();
    let (_, body) = resources::dispatch(&st, "GET", "/admin/settings/imap_port", &json!({}))
        .await
        .unwrap();
    assert_eq!(body.unwrap()["is_set"], true);
}

/// The overlap check uses the effective other path, including a legacy
/// `chatmail { admin_path ... }` directive that is not protected.
#[tokio::test]
async fn admin_web_path_overlap_uses_file_api_path() {
    let cfg = AppConfig {
        admin_path: Some("/panel/api".into()),
        ..AppConfig::default()
    };
    let (st, _dir) = test_state("secret-token-01234567890123456789012345678901", cfg).await;
    let err = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/admin_web_path",
        &json!({"action":"set", "value":"/panel"}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
    for key in [
        chatmail_db::settings_keys::ADMIN_WEB_PATH,
        chatmail_db::settings_keys::ADMIN_WEB_ENABLED,
    ] {
        assert!(chatmail_db::settings::get_stored_setting(&st.pool, key)
            .await
            .unwrap()
            .is_none());
    }
    // A non-overlapping path is stored (the route reload needs a live server).
    let _ = resources::dispatch(
        &st,
        "POST",
        "/admin/settings/admin_web_path",
        &json!({"action":"set", "value":"/dashboard"}),
    )
    .await;
    assert_eq!(
        chatmail_db::settings::get_stored_setting(
            &st.pool,
            chatmail_db::settings_keys::ADMIN_WEB_PATH
        )
        .await
        .unwrap()
        .as_deref(),
        Some("/dashboard")
    );
}
