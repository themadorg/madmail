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

use chatmail_config::{parse_maddy_config, AppConfig, RuntimeListeners};
use chatmail_db::{delete_setting, init_memory_db, set_setting, settings_keys};
use chatmail_state::AppState;

use crate::context_cache::WwwContextCache;
use crate::template::{build_context, TemplateEngine};

#[tokio::test]
async fn www_index_renders() {
    let pool = init_memory_db().await.unwrap();
    let _dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.imap_listen = Some("0.0.0.0:1143".into());
    cfg.submission_listen = Some("0.0.0.0:2525".into());
    let runtime = RuntimeListeners {
        imap_plain_addr: Some("0.0.0.0:1143".into()),
        imap_tls_addr: None,
        submission_plain_addr: Some("0.0.0.0:2525".into()),
        submission_tls_addr: None,
        smtp_addr: None,
        http_plain_addr: Some("0.0.0.0:8080".into()),
        http_tls_addr: None,
        alpn_imap_on_https: false,
        alpn_smtp_on_https: false,
    };
    let dir = tempfile::tempdir().unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(
        &pool,
        &cfg,
        None,
        Some("192.168.0.5:8080"),
        Some(&runtime),
        dir.path(),
        &cache,
    )
    .await
    .unwrap();
    assert_eq!(ctx.DcloginImapSecurity, "plain");
    assert_eq!(ctx.ImapPortStartTLS, "1143");
    let engine = TemplateEngine::new();
    let html = engine.render("index.html", &ctx).unwrap();
    assert!(html.contains("Chat Server"));
    assert!(html.contains("main.css"));
    assert!(ctx.PasswordSignupEnabled);
    assert!(html.contains(r#"const passwordSignupEnabled = "true" === "true";"#));
}

/// #235: with registration open and JIT disabled, the page must create the
/// account through `POST /new` instead of handing out a password-only login.
#[tokio::test]
async fn index_uses_new_api_when_jit_disabled() {
    let pool = init_memory_db().await.unwrap();
    set_setting(&pool, settings_keys::REGISTRATION_OPEN, "true")
        .await
        .unwrap();
    set_setting(&pool, settings_keys::JIT_REGISTRATION_ENABLED, "false")
        .await
        .unwrap();
    let cfg = AppConfig::default();
    let dir = tempfile::tempdir().unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();
    assert!(ctx.RegistrationOpen);
    assert!(!ctx.JitRegistrationEnabled);
    assert!(!ctx.PasswordSignupEnabled);
    let html = TemplateEngine::new().render("index.html", &ctx).unwrap();
    assert!(html.contains(r#"const passwordSignupEnabled = "false" === "true";"#));
    assert!(html.contains("fetch('/new'"));
    assert!(html.contains("if (registrationOpen && passwordSignupEnabled)"));
    assert!(html.contains("generate-btn"));
}

/// Invite-only: the page must not hand out a password-only login that would
/// skip the token check.
#[tokio::test]
async fn index_uses_new_api_when_token_required() {
    let pool = init_memory_db().await.unwrap();
    set_setting(&pool, settings_keys::REGISTRATION_OPEN, "true")
        .await
        .unwrap();
    set_setting(&pool, settings_keys::JIT_REGISTRATION_ENABLED, "true")
        .await
        .unwrap();
    set_setting(&pool, settings_keys::REGISTRATION_TOKEN_REQUIRED, "true")
        .await
        .unwrap();
    let cfg = AppConfig::default();
    let dir = tempfile::tempdir().unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();
    assert!(ctx.RegistrationOpen);
    assert!(ctx.JitRegistrationEnabled);
    assert!(!ctx.PasswordSignupEnabled);
}

/// #235: the settings snapshot follows the database within seconds, but IMAP
/// and SMTP read the sign-up gate from the auth cache until reload. Reopening
/// registration (or enabling JIT) without a reload must not make the live page
/// hand out credentials that the first login would refuse.
#[tokio::test]
async fn live_index_follows_auth_cache_gate_not_db() {
    use axum::body::to_bytes;
    use axum::http::Request;
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    set_setting(&pool, settings_keys::JIT_REGISTRATION_ENABLED, "true")
        .await
        .unwrap();
    set_setting(&pool, settings_keys::REGISTRATION_OPEN, "false")
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    app_state.auth.hydrate(&pool).await.unwrap();
    assert!(!app_state.auth.jit_registration_enabled());

    // `madmail registration open` without `madmail reload`.
    set_setting(&pool, settings_keys::REGISTRATION_OPEN, "true")
        .await
        .unwrap();

    let get_index = |app: axum::Router| async move {
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    };

    let www = crate::WwwState::new(
        pool.clone(),
        Arc::clone(&app_state),
        AppConfig::default(),
        dir.path(),
    );
    let html = get_index(crate::www_router(www)).await;
    assert!(html.contains(r#"const registrationOpen = "true" === "true";"#));
    assert!(html.contains(r#"const passwordSignupEnabled = "false" === "true";"#));

    // After reload the auth cache allows first login, and the page may make
    // credentials in the browser again.
    app_state.auth.hydrate(&pool).await.unwrap();
    let www = crate::WwwState::new(pool, app_state, AppConfig::default(), dir.path());
    let html = get_index(crate::www_router(www)).await;
    assert!(html.contains(r#"const passwordSignupEnabled = "true" === "true";"#));
}

#[tokio::test]
async fn www_registration_domain_from_host_ip() {
    let pool = init_memory_db().await.unwrap();
    let cfg = AppConfig::default();
    let dir = tempfile::tempdir().unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(
        &pool,
        &cfg,
        None,
        Some("127.0.0.1:8080"),
        None,
        dir.path(),
        &cache,
    )
    .await
    .unwrap();
    assert_eq!(ctx.MailDomain, "[127.0.0.1]");
    let html = TemplateEngine::new().render("index.html", &ctx).unwrap();
    assert!(
        html.contains("formatEmail(username, REGISTRATION_DOMAIN)"),
        "JIT registration must use server registration domain"
    );
    assert!(
        html.contains("const REGISTRATION_DOMAIN = \"127.0.0.1\""),
        "registration domain must be bare IP for formatEmail bracketing"
    );
}

#[tokio::test]
async fn www_smtp_ports_from_db() {
    let pool = init_memory_db().await.unwrap();
    set_setting(&pool, settings_keys::SUBMISSION_PORT, "2587")
        .await
        .unwrap();
    let cfg = AppConfig {
        submission_listen: Some("0.0.0.0:2525".into()),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();
    assert_eq!(ctx.SmtpPortStartTLS, "2587");
    let html = TemplateEngine::new().render("index.html", &ctx).unwrap();
    assert!(html.contains("2587"));
}

#[tokio::test]
async fn www_info_page_uses_config_and_db() {
    let pool = init_memory_db().await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.default_quota = Some("1G".into());
    cfg.retention = Some("168h".into());
    cfg.mail_domain = Some("info.example".into());
    let dir = tempfile::tempdir().unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();
    assert_eq!(ctx.DefaultQuota, 1024 * 1024 * 1024);
    assert!(ctx
        .MessageRetentionLine
        .as_deref()
        .is_some_and(|s| s.contains("7 days")));
    let engine = TemplateEngine::new();
    let html = engine.render("info.html", &ctx).unwrap();
    assert!(html.contains("1.0 GB") || html.contains("1024"));
    assert!(html.contains("7 days"));
    assert!(!html.contains("after 20 days"));
}

#[tokio::test]
async fn www_language_from_db() {
    let pool = init_memory_db().await.unwrap();
    set_setting(&pool, settings_keys::LANGUAGE, "fa")
        .await
        .unwrap();
    let cfg = AppConfig::default();
    let dir = tempfile::tempdir().unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();
    assert_eq!(ctx.Language, "fa");
    let html = TemplateEngine::new().render("index.html", &ctx).unwrap();
    assert!(html.contains(r#"lang="fa""#));
    assert!(html.contains(r#"dir="rtl""#));
    assert!(html.contains(r#"const PAGE_LANG = "fa""#));
}

#[tokio::test]
async fn www_static_logo() {
    assert!(crate::assets::read_asset("logo.svg").is_some());
}

#[tokio::test]
async fn default_config_www_is_embedded_ram() {
    let pool = init_memory_db().await.unwrap();
    let cfg = AppConfig::default();
    assert!(cfg.www_dir.is_none());
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(AppState::new(dir.path(), pool.clone()));
    let st = crate::WwwState::new(pool, app, cfg.clone(), dir.path());
    assert!(st.uses_embedded_www());
    assert!(!st.uses_external_www());
    assert!(st.templates.is_embedded());
    assert!(!st.templates.is_external());
    assert!(
        st.load_asset("main.css").is_some(),
        "main.css must be preloaded in RAM"
    );
    assert!(
        st.load_asset("logo.svg").is_some(),
        "logo.svg must be served from embedded RAM"
    );
}

/// External `www_dir` must re-read HTML/CSS from disk when files change (`html-export` + `html-serve`).
#[tokio::test]
async fn external_www_live_reload() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("index.html");
    std::fs::write(
        &index,
        "<!DOCTYPE html><html><body>{{ MailDomain }}</body></html>",
    )
    .unwrap();
    std::fs::write(dir.path().join("marker.css"), "body { color: red; }").unwrap();

    let mut cfg = AppConfig::default();
    cfg.www_dir = Some(dir.path().to_path_buf());
    cfg.mail_domain = Some("live.test".into());

    let engine = TemplateEngine::from_config(&cfg);
    assert!(engine.is_external());

    let pool = init_memory_db().await.unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();
    assert!(engine
        .render("index.html", &ctx)
        .unwrap()
        .contains("live.test"));

    std::fs::write(
        &index,
        "<!DOCTYPE html><html><body>updated-html</body></html>",
    )
    .unwrap();
    std::fs::write(dir.path().join("marker.css"), "body { color: blue; }").unwrap();

    assert!(engine
        .render("index.html", &ctx)
        .unwrap()
        .contains("updated-html"));

    let app = Arc::new(AppState::new(dir.path(), pool.clone()));
    let st = crate::WwwState::new(pool, app, cfg, dir.path());
    let css = st.load_asset("marker.css").unwrap();
    assert!(css.windows(4).any(|w| w == b"blue"));
    let css2 = st.load_asset("marker.css").unwrap();
    assert!(css2.windows(4).any(|w| w == b"blue"));
}

/// External `www_dir` accepts Madmail Go template syntax (`{{if .Field}}`).
#[tokio::test]
async fn external_www_go_template_syntax() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.html"),
        r#"<!DOCTYPE html><html><body>{{if .RegistrationOpen}}open{{else}}closed{{end}} {{.MailDomain}}</body></html>"#,
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.www_dir = Some(dir.path().to_path_buf());
    cfg.mail_domain = Some("go.test".into());

    let engine = TemplateEngine::from_config(&cfg);
    let pool = init_memory_db().await.unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();

    let html = engine.render("index.html", &ctx).unwrap();
    assert!(html.contains("go.test"));
    assert!(
        html.contains("open") || html.contains("closed"),
        "expected registration branch, got: {html}"
    );
}

/// Regression for operator custom pages: `{{if not .RegistrationOpen}}` must render,
/// not fail with Minijinja `unexpected '.'` (was index.html:234-class failures).
#[tokio::test]
async fn external_www_go_if_not_registration_open() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.html"),
        r#"<!DOCTYPE html><html><body>
{{if not .RegistrationOpen}}
<p id="closed">registration is closed</p>
{{else}}
<p id="open">registration is open</p>
{{end}}
<span>{{.MailDomain | cleanDomain}}</span>
</body></html>"#,
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.www_dir = Some(dir.path().to_path_buf());
    cfg.mail_domain = Some("example.org".into());

    let engine = TemplateEngine::from_config(&cfg);
    let pool = init_memory_db().await.unwrap();
    // Force registration closed for deterministic branch.
    chatmail_db::set_setting(
        &pool,
        chatmail_db::settings_keys::REGISTRATION_OPEN,
        "false",
    )
    .await
    .unwrap();
    let cache = WwwContextCache::new();
    let ctx = build_context(&pool, &cfg, None, None, None, dir.path(), &cache)
        .await
        .unwrap();
    assert!(
        !ctx.RegistrationOpen,
        "test setup: registration should be closed"
    );

    let html = engine
        .render("index.html", &ctx)
        .expect("if not .RegistrationOpen must convert and render");
    assert!(
        html.contains("registration is closed"),
        "expected closed branch, got: {html}"
    );
    assert!(!html.contains("registration is open"), "got: {html}");
    assert!(html.contains("example.org"), "got: {html}");
    assert!(!html.contains("{{if"), "Go markers leaked: {html}");
    assert!(!html.contains(".RegistrationOpen"), "got: {html}");
}

#[test]
fn www_credential_policy_from_maddy_conf() {
    let content = r#"
chatmail tls://0.0.0.0:443 {
    mail_domain example.org
    username_length 8
    password_length 16
    min_username_length 8
    max_username_length 20
    password_min_length 8
}
"#;
    let cfg = parse_maddy_config(content).unwrap();
    let p = cfg.credential_policy();
    assert_eq!(p.generated_username_length(), 8);
    assert_eq!(p.generated_password_length(), 16);
    assert_eq!(p.min_username_length, 8);
    assert_eq!(p.password_min_length, 8);
}

#[tokio::test]
async fn binary_download_route_serves_current_executable() {
    use axum::body::to_bytes;
    use axum::http::Request;
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    let app = crate::www_router(crate::WwwState::new(
        pool,
        app_state,
        AppConfig::default(),
        dir.path(),
    ));

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/madmail")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let exe = tokio::fs::read(std::env::current_exe().unwrap())
        .await
        .unwrap();
    assert_eq!(body.as_ref(), exe.as_slice());
}

#[tokio::test]
async fn webimap_send_oversize_returns_message_file_too_big() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use chatmail_auth::hash_password;
    use chatmail_config::{effective_max_message_bytes, AppConfig};
    use chatmail_db::{init_memory_db, passwords, set_setting, settings_keys};
    use chatmail_state::AppState;
    use chatmail_types::MESSAGE_FILE_TOO_BIG;

    let pool = init_memory_db().await.unwrap();
    set_setting(&pool, settings_keys::WEBSMTP_ENABLED, "true")
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.appendlimit = Some("1M".into());
    let max = effective_max_message_bytes(&cfg);
    let app_state = Arc::new(AppState::with_quota_and_message_limit(
        dir.path(),
        chatmail_config::DEFAULT_QUOTA_BYTES,
        &cfg,
        pool.clone(),
    ));
    set_setting(&pool, chatmail_db::settings_keys::APPENDLIMIT, "1M")
        .await
        .unwrap();
    set_setting(&pool, chatmail_db::settings_keys::MAX_MESSAGE_SIZE, "1M")
        .await
        .unwrap();
    app_state
        .message_size
        .refresh_from_db(&pool, &cfg)
        .await
        .unwrap();
    let hash = hash_password("secret").unwrap();
    passwords::create_user(&pool, "u@x.org", &hash)
        .await
        .unwrap();
    app_state.auth.hydrate(&pool).await.unwrap();

    let app = crate::www_router(crate::WwwState::new(pool, app_state, cfg, dir.path()));

    let body = "x".repeat((max + 1) as usize);
    let payload = serde_json::json!({
        "from": "u@x.org",
        "to": ["u@x.org"],
        "body": body
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webimap/send")
                .header("x-email", "u@x.org")
                .header("x-password", "secret")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        v.get("error").and_then(|e| e.as_str()),
        Some(MESSAGE_FILE_TOO_BIG)
    );
}

#[test]
fn web_delivery_error_maps_message_too_large_to_413() {
    use crate::handlers::web_delivery_error;
    use chatmail_types::{ChatmailError, MESSAGE_FILE_TOO_BIG};

    let (status, msg) = web_delivery_error(&ChatmailError::MessageTooLarge);
    assert_eq!(status, axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(msg, MESSAGE_FILE_TOO_BIG);
}

#[tokio::test]
async fn app_state_check_message_size_enforces_limit() {
    use chatmail_state::AppState;
    use chatmail_types::ChatmailError;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.appendlimit = Some("4K".into());
    let app = AppState::with_quota_and_message_limit(
        dir.path(),
        chatmail_config::DEFAULT_QUOTA_BYTES,
        &cfg,
        pool,
    );
    app.check_message_size(4096).unwrap();
    let err = app.check_message_size(4097).unwrap_err();
    assert!(matches!(err, ChatmailError::MessageTooLarge));
}

#[tokio::test]
async fn www_state_constructs() {
    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(AppState::new(dir.path(), pool.clone()));
    let _state = crate::WwwState::new(pool, app, AppConfig::default(), dir.path());
}

#[test]
fn connect_host_for_dclogin_prefers_fallback_over_localhost() {
    let js = crate::assets::read_asset("main.js").expect("main.js");
    let text = String::from_utf8_lossy(&js.data);
    assert!(
        text.contains("fromPage === 'localhost'"),
        "main.js must skip localhost for dclogin ih/sh"
    );
    assert!(
        text.contains("fromPage === '127.0.0.1'"),
        "main.js must skip loopback for dclogin ih/sh"
    );
}

#[tokio::test]
async fn new_account_returns_dclogin_url_with_ssl_hints() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.primary_domain = Some("192.0.2.1".into());
    cfg.imap_tls_listen = Some("0.0.0.0:993".into());
    cfg.submission_tls_listen = Some("0.0.0.0:465".into());

    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    app_state.auth.hydrate(&pool).await.unwrap();
    app_state.listener_ports.set_runtime(
        "0.0.0.0:25",
        None,
        Some("0.0.0.0:993".into()),
        None,
        Some("0.0.0.0:465".into()),
        None,
        None,
    );

    let app = crate::www_router(crate::WwwState::new(pool, app_state, cfg, dir.path()));
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/new")
                .header("host", "192.0.2.1")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let email = v.get("email").and_then(|e| e.as_str()).expect("email");
    let _password = v
        .get("password")
        .and_then(|p| p.as_str())
        .expect("password");
    let url = v
        .get("dclogin_url")
        .and_then(|u| u.as_str())
        .expect("dclogin_url");
    assert!(email.contains("@["));
    assert!(url.starts_with("dclogin:"));
    assert!(url.contains("ih=192.0.2.1"));
    assert!(url.contains("sh=192.0.2.1"));
    assert!(url.contains("is=ssl"));
    assert!(url.contains("ss=ssl"));
    assert!(url.contains(email));
}

#[tokio::test]
async fn mail_autoconfig_omits_https_alpn_when_not_configured() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.mail_domain = Some("example.org".into());
    cfg.imap_tls_listen = Some("0.0.0.0:993".into());
    cfg.submission_tls_listen = Some("0.0.0.0:465".into());
    cfg.http_tls_listen = Some("0.0.0.0:443".into());

    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    app_state.listener_ports.set_runtime(
        "0.0.0.0:25",
        Some("0.0.0.0:143".into()),
        Some("0.0.0.0:993".into()),
        Some("0.0.0.0:587".into()),
        Some("0.0.0.0:465".into()),
        None,
        Some("0.0.0.0:443".into()),
    );

    let app = crate::www_router(crate::WwwState::new(pool, app_state, cfg, dir.path()));
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/.well-known/autoconfig/mail/config-v1.1.xml")
                .header("host", "example.org")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let xml = String::from_utf8_lossy(&bytes);
    assert!(xml.contains("<port>993</port>"));
    assert!(xml.contains("<port>143</port>"));
    assert!(!xml.contains("<port>443</port>"));
}

/// P12-IT03: end to end — with `alpn_imap` / `alpn_smtp` configured, the served
/// autoconfig XML offers 443 for both IMAP and submission, after the dedicated
/// ports.
#[tokio::test]
async fn p12_it03_mail_autoconfig_advertises_https_alpn_when_configured() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.mail_domain = Some("example.org".into());
    cfg.imap_tls_listen = Some("0.0.0.0:993".into());
    cfg.submission_tls_listen = Some("0.0.0.0:465".into());
    cfg.http_tls_listen = Some("0.0.0.0:443".into());
    cfg.alpn_imap = Some("imap".into());
    cfg.alpn_smtp = Some("smtp".into());

    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    app_state.shared_port.set_imap(true);
    app_state.shared_port.set_smtp(true);
    app_state.listener_ports.set_runtime(
        "0.0.0.0:25",
        None,
        Some("0.0.0.0:993".into()),
        None,
        Some("0.0.0.0:465".into()),
        None,
        Some("0.0.0.0:443".into()),
    );

    let app = crate::www_router(crate::WwwState::new(pool, app_state, cfg, dir.path()));
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/.well-known/autoconfig/mail/config-v1.1.xml")
                .header("host", "example.org")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let xml = String::from_utf8_lossy(&bytes);
    assert!(xml.contains("<port>993</port>"));
    assert!(xml.contains("<port>465</port>"));
    assert_eq!(xml.matches("<port>443</port>").count(), 2);
}

/// P12-IT10: what we advertise to clients follows the live toggle.
///
/// Autoconfig is the half that is easy to forget when a protocol is switched off:
/// a client that keeps being told to use 443 would go on dialling a port that no
/// longer serves it. The handler therefore reads the flags rather than a snapshot
/// taken at boot, and this drives the real served XML to prove it.
#[tokio::test]
async fn p12_it10_autoconfig_follows_the_live_shared_port_toggle() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.mail_domain = Some("example.org".into());
    cfg.imap_tls_listen = Some("0.0.0.0:993".into());
    cfg.submission_tls_listen = Some("0.0.0.0:465".into());
    cfg.http_tls_listen = Some("0.0.0.0:443".into());
    cfg.alpn_imap = Some("imap".into());
    cfg.alpn_smtp = Some("smtp".into());

    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    app_state.listener_ports.set_runtime(
        "0.0.0.0:25",
        None,
        Some("0.0.0.0:993".into()),
        None,
        Some("0.0.0.0:465".into()),
        None,
        Some("0.0.0.0:443".into()),
    );
    let app = crate::www_router(crate::WwwState::new(
        pool,
        Arc::clone(&app_state),
        cfg,
        dir.path(),
    ));

    let fetch = |app: axum::Router| async move {
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/.well-known/autoconfig/mail/config-v1.1.xml")
                    .header("host", "example.org")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    };

    app_state.shared_port.set_imap(true);
    app_state.shared_port.set_smtp(true);
    assert_eq!(
        fetch(app.clone()).await.matches("<port>443</port>").count(),
        2,
        "both protocols advertised while enabled"
    );

    app_state.shared_port.set_imap(false);
    let xml = fetch(app.clone()).await;
    assert_eq!(
        xml.matches("<port>443</port>").count(),
        1,
        "the disabled protocol must stop being advertised"
    );

    app_state.shared_port.set_smtp(false);
    let xml = fetch(app).await;
    assert!(
        !xml.contains("<port>443</port>"),
        "nothing on 443 once both are off"
    );
    assert!(xml.contains("<port>993</port>"), "dedicated ports remain");
}

/// Contact sharing: POST /share persists to sharing.db; GET /{slug} renders contact page.
#[tokio::test]
async fn contact_sharing_post_and_slug_view() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use chatmail_db::{get_sharing_contact, init_sharing_db};
    use chatmail_state::AppState;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.enable_contact_sharing = true;
    cfg.mail_domain = Some("share.test".into());

    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    let app = crate::www_router(crate::WwwState::new(
        pool.clone(),
        app_state,
        cfg,
        dir.path(),
    ));

    let form = "url=https%3A%2F%2Fi.delta.chat%2F%23ABCDEF0123456789%26name%3DTest&name=Alice&slug=alicepage";
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/share")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("alicepage"));

    let sharing_db = dir.path().join("sharing.db");
    let sharing_pool = init_sharing_db(&sharing_db).await.unwrap();
    let row = get_sharing_contact(&sharing_pool, "alicepage")
        .await
        .unwrap()
        .expect("contact row");
    assert_eq!(row.name, "Alice");
    assert!(row.url.starts_with("openpgp4fpr:"));

    let view = app
        .oneshot(
            Request::builder()
                .uri("/alicepage")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(view.status(), StatusCode::OK);
    let view_body = to_bytes(view.into_body(), usize::MAX).await.unwrap();
    let page = String::from_utf8_lossy(&view_body);
    assert!(page.contains("Alice"));
    assert!(page.contains("openpgp4fpr:"));
}

/// Regression for #94: share page must POST urlencoded fields, not bare FormData/multipart.
#[tokio::test]
async fn contact_share_page_posts_urlencoded() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use chatmail_state::AppState;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.enable_contact_sharing = true;
    cfg.mail_domain = Some("share.test".into());

    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    let app = crate::www_router(crate::WwwState::new(pool, app_state, cfg, dir.path()));

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/share")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = String::from_utf8_lossy(&body);
    assert!(
        html.contains("application/x-www-form-urlencoded"),
        "share form JS must set Content-Type for axum::Form"
    );
    assert!(
        html.contains("URLSearchParams"),
        "share form must encode fields as urlencoded, not multipart FormData"
    );
    assert!(
        !html.contains("body: formData"),
        "must not POST raw FormData (multipart) — that triggers HTTP 415 from axum::Form"
    );
}

/// Server contract: multipart bodies are rejected (axum::Form). Matches browser FormData without conversion.
#[tokio::test]
async fn contact_sharing_rejects_multipart_form() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use chatmail_state::AppState;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.enable_contact_sharing = true;
    cfg.mail_domain = Some("share.test".into());

    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    let app = crate::www_router(crate::WwwState::new(pool, app_state, cfg, dir.path()));

    let boundary = "----madmailShareBoundary";
    let body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"name\"\r\n\r\n\
         Alice\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"slug\"\r\n\r\n\
         multipage\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"url\"\r\n\r\n\
         https://i.delta.chat/#ABCDEF0123456789\r\n\
         --{boundary}--\r\n"
    );
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/share")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("application/x-www-form-urlencoded"),
        "unexpected rejection body: {text}"
    );
}

/// A database override gates public pages immediately and leaves sharing.db in place.
#[tokio::test]
async fn contact_sharing_override_hides_pages_without_deleting_links() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use chatmail_db::{get_sharing_contact, init_sharing_db};

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.enable_contact_sharing = false;
    cfg.mail_domain = Some("share.test".into());
    let sharing_db = dir.path().join("sharing.db");

    let app = crate::www_router(crate::WwwState::new(
        pool.clone(),
        Arc::new(AppState::new(dir.path(), pool.clone())),
        cfg.clone(),
        dir.path(),
    ));

    let hidden = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/share")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    assert!(
        !sharing_db.exists(),
        "a disabled GET must not create sharing.db"
    );

    set_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED, "true")
        .await
        .unwrap();
    let form = "url=https%3A%2F%2Fi.delta.chat%2F%23ABCDEF0123456789%26name%3DTest&name=Alice&slug=alicepage";
    let created = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/share")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);

    set_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED, "false")
        .await
        .unwrap();
    for uri in ["/share", "/alicepage"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    let rejected = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/share")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::NOT_FOUND);

    let sharing_pool = init_sharing_db(&sharing_db).await.unwrap();
    let row = get_sharing_contact(&sharing_pool, "alicepage")
        .await
        .unwrap()
        .expect("saved link");
    assert_eq!(row.name, "Alice");

    // Same files and pool, new process state: the saved disable still wins over config.
    cfg.enable_contact_sharing = true;
    let restarted = crate::www_router(crate::WwwState::new(
        pool.clone(),
        Arc::new(AppState::new(dir.path(), pool.clone())),
        cfg.clone(),
        dir.path(),
    ));
    let still_hidden = restarted
        .clone()
        .oneshot(
            Request::builder()
                .uri("/alicepage")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(still_hidden.status(), StatusCode::NOT_FOUND);

    delete_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED)
        .await
        .unwrap();
    let restored = restarted
        .oneshot(
            Request::builder()
                .uri("/alicepage")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restored.status(), StatusCode::OK);
    let page = to_bytes(restored.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&page).contains("Alice"));
}

/// Dev browser access (WebIMAP + WebSMTP) also applies CORS to `POST /new` / OPTIONS.
#[tokio::test]
async fn new_account_cors_reflects_origin_when_browser_access_enabled() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    set_setting(&pool, settings_keys::WEBIMAP_ENABLED, "true")
        .await
        .unwrap();
    set_setting(&pool, settings_keys::WEBSMTP_ENABLED, "true")
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg = AppConfig::default();
    let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
    app_state.auth.hydrate(&pool).await.unwrap();
    let app = crate::www_router(crate::WwwState::new(pool, app_state, cfg, dir.path()));

    let origin = "http://127.0.0.1:5173";

    let preflight = app
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/new")
                .header("origin", origin)
                .header("access-control-request-method", "POST")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some(origin)
    );

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/new")
                .header("origin", origin)
                .header("host", "example.org")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some(origin)
    );
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(v.get("email").and_then(|e| e.as_str()).is_some());
}

#[test]
fn database_docs_are_v2_sqlite_or_postgres() {
    for src in [
        include_str!("../www-src/docs/en/database.html"),
        include_str!("../www-src/docs/es/database.html"),
        include_str!("../www-src/docs/fa/database.html"),
        include_str!("../www-src/docs/ru/database.html"),
        include_str!("../www-src/database_docs.html"),
    ] {
        assert!(
            src.contains("sqlite-to-postgres"),
            "in-server database docs must mention the copy CLI"
        );
        assert!(
            !src.contains("now supports <strong>GORM</strong>"),
            "GORM is Go-era copy, not v2"
        );
        assert!(
            !src.contains("tcp(localhost:3306)"),
            "MySQL DSN must not be documented as a backend"
        );
    }
    let translations = include_str!("../www-src/translations.js");
    assert!(!translations.contains("PostgreSQL and MySQL"));
}

#[tokio::test]
async fn registration_uses_each_configured_browser_domain_and_authenticates() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg = parse_maddy_config("$(primary_domain) = b.com,c.com,1.1.1.1,2001:db8::1\n$(local_domains) = $(primary_domain)\n").unwrap();
    let state = Arc::new(AppState::new(dir.path(), pool.clone()));
    state.auth.hydrate(&pool).await.unwrap();
    let router = crate::www_router(crate::WwwState::new(
        pool.clone(),
        state.clone(),
        cfg.clone(),
        dir.path(),
    ));
    let auth = chatmail_auth::AuthContext {
        pool: pool.clone(),
        state,
        primary_domain: "b.com".into(),
        jit_domain: cfg.effective_jit_domain("b.com"),
        credential_policy: cfg.credential_policy(),
    };
    let cache = WwwContextCache::new();
    for (host, expected) in [
        ("b.com", "b.com"),
        ("c.com:8080", "c.com"),
        ("1.1.1.1:8080", "[1.1.1.1]"),
        ("foreign.com", "b.com"),
        ("b.com,c.com,1.1.1.1,2001:db8::1", "b.com"),
        ("[2001:db8::1]:8080", "2001:db8::1"),
    ] {
        let ctx = build_context(&pool, &cfg, None, Some(host), None, dir.path(), &cache)
            .await
            .unwrap();
        assert_eq!(ctx.MailDomain, expected);
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/new")
                    .header("host", host)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let data: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let email = data["email"].as_str().unwrap();
        let password = data["password"].as_str().unwrap();
        assert!(email.ends_with(&format!("@{expected}")), "{email}");
        assert!(chatmail_db::passwords::user_exists(&pool, email)
            .await
            .unwrap());
        chatmail_auth::authenticate(&auth, email, password)
            .await
            .unwrap();
        if expected == "2001:db8::1" {
            let bracketed = email.replace("@2001:db8::1", "@[2001:db8::1]");
            chatmail_auth::authenticate(&auth, &bracketed, password)
                .await
                .unwrap();
            assert!(!chatmail_db::passwords::user_exists(&pool, &bracketed)
                .await
                .unwrap());
            assert!(auth.state.auth.local_recipient_allowed(&bracketed));
        }
    }
    for domain in ["b.com", "c.com", "[1.1.1.1]"] {
        chatmail_auth::authenticate(&auth, &format!("jituser1@{domain}"), "longpassword1")
            .await
            .unwrap();
    }
    assert!(
        chatmail_auth::authenticate(&auth, "jituser1@foreign.com", "longpassword1")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ipv6_existing_bare_account_is_shared_by_page_new_and_login() {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg = parse_maddy_config("$(primary_domain) = 2001:db8::1\n$(local_domains) = $(primary_domain) [2001:db8::1] 2001:db8::1\n").unwrap();
    let hash = chatmail_auth::hash_password("longpassword1").unwrap();
    chatmail_db::passwords::create_user(&pool, "existing@2001:db8::1", &hash)
        .await
        .unwrap();
    let state = Arc::new(AppState::new(dir.path(), pool.clone()));
    let auth = chatmail_auth::AuthContext {
        pool: pool.clone(),
        state: state.clone(),
        primary_domain: "2001:db8::1".into(),
        jit_domain: cfg.effective_jit_domain("2001:db8::1"),
        credential_policy: cfg.credential_policy(),
    };
    // Cold DB login must use the existing row even through the bracketed spelling.
    chatmail_auth::authenticate(&auth, "existing@[2001:db8::1]", "longpassword1")
        .await
        .unwrap();
    state.auth.hydrate(&pool).await.unwrap();
    chatmail_auth::authenticate(&auth, "existing@[2001:db8::1]", "longpassword1")
        .await
        .unwrap();
    assert!(
        chatmail_auth::authenticate(&auth, "existing@[2001:db8::1]", "wrongpassword1")
            .await
            .is_err()
    );
    let router = crate::www_router(crate::WwwState::new(pool.clone(), state, cfg, dir.path()));
    let page = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .header("host", "[2001:db8::1]:8080")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = String::from_utf8(
        to_bytes(page.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        html.contains("REGISTRATION_DOMAIN = \"2001:db8::1\""),
        "{html}"
    );
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/new")
                .header("host", "[2001:db8::1]:8080")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let data: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    let email = data["email"].as_str().unwrap();
    assert!(email.ends_with("@2001:db8::1"));
    chatmail_auth::authenticate(
        &auth,
        &email.replace("@2001:db8::1", "@[2001:db8::1]"),
        data["password"].as_str().unwrap(),
    )
    .await
    .unwrap();
    let rows = chatmail_db::passwords::list_all_credentials(&pool)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|(user, _)| user.ends_with("@2001:db8::1")));
}

#[tokio::test]
async fn documentation_follows_admin_language_even_with_reader_query() {
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    for language in ["fa", "en", "ru", "es"] {
        set_setting(&pool, settings_keys::LANGUAGE, language)
            .await
            .unwrap();
        let app = Arc::new(AppState::new(dir.path(), pool.clone()));
        let router = crate::www_router(crate::WwwState::new(
            pool.clone(),
            app,
            AppConfig::default(),
            dir.path(),
        ));
        for uri in [
            "/docs/database",
            "/docs/database?lang=en",
            "/docs/database?lang=fa",
            "/docs/",
        ] {
            let response = router
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let html = String::from_utf8(
                to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            assert!(
                html.contains(&format!("lang=\"{language}\"")),
                "{uri}: {language}"
            );
            assert!(!html.contains("document-languages"));
        }
    }
}

#[test]
fn every_page_declares_the_favicon_and_the_colour_mode_control() {
    let mut checked = 0;
    for path in crate::assets::WwwAssets::iter() {
        if !path.ends_with(".html") {
            continue;
        }
        // app.html is the web client's own page, with its own head and control.
        if path == "app.html" {
            continue;
        }
        let file = crate::assets::WwwAssets::get(&path).expect("embedded page");
        let src = String::from_utf8_lossy(&file.data);
        assert!(
            src.contains("rel=\"icon\""),
            "{} does not declare a favicon",
            path
        );
        assert!(
            src.contains("class=\"mode-button\""),
            "{} does not carry the colour mode control",
            path
        );
        checked += 1;
    }
    assert!(checked > 0, "no embedded pages were checked");
}

/// The icon paths are copied Lucide artwork, some of it Feather-derived, so both
/// notices ship in every page that carries them. Keyed on the artwork rather than
/// on a list of pages: adding the control somewhere new without its notice fails
/// here instead of shipping.
#[test]
fn every_page_with_the_icons_carries_their_licence_notices() {
    let mut checked = 0;
    for path in crate::assets::WwwAssets::iter() {
        if !path.ends_with(".html") {
            continue;
        }
        let file = crate::assets::WwwAssets::get(&path).expect("embedded page");
        let src = String::from_utf8_lossy(&file.data);
        if !src.contains("class=\"mi-auto\"") {
            continue;
        }
        assert!(
            src.contains("Copyright (c) 2026 Lucide Icons and Contributors"),
            "{} carries the icons without the Lucide copyright notice",
            path
        );
        assert!(
            src.contains("Permission to use, copy, modify, and/or distribute"),
            "{} carries the icons without the ISC permission notice",
            path
        );
        assert!(
            src.contains("Copyright (c) 2013-present Cole Bemis"),
            "{} carries the icons without the Feather copyright notice",
            path
        );
        assert!(
            src.contains("Permission is hereby granted, free of charge"),
            "{} carries the icons without the MIT permission notice",
            path
        );
        checked += 1;
    }
    assert!(checked > 0, "no pages with the icons were checked");
}

#[test]
fn logo_begins_with_its_xml_declaration() {
    let file = crate::assets::WwwAssets::get("logo.svg").expect("logo.svg is embedded");
    let src = String::from_utf8_lossy(&file.data);
    assert!(
        src.starts_with("<?xml"),
        "an XML declaration must be the first thing in the document; with anything \
         before it browsers reject the file and the favicon silently fails to render"
    );
}

#[test]
fn the_colour_mode_bootstrap_is_identical_in_every_copy() {
    const OPEN: &str = "\n(function () {\n";
    const CLOSE: &str = "\n})();\n";
    const COPIES: [&str; 5] = [
        "main.js",
        "docker_docs.html",
        "relay_docs.html",
        "docs/fa/docker.html",
        "docs/fa/relay.html",
    ];
    let mut first: Option<String> = None;
    for path in COPIES {
        let file = crate::assets::WwwAssets::get(path).expect("embedded copy");
        let src = String::from_utf8_lossy(&file.data).into_owned();
        assert_eq!(
            src.matches(OPEN).count(),
            1,
            "{} does not contain exactly one bootstrap",
            path
        );
        let start = src.find(OPEN).expect("bootstrap start");
        let end = src[start..].find(CLOSE).expect("bootstrap end") + start + CLOSE.len();
        let block = src[start..end].to_string();
        match &first {
            None => first = Some(block),
            Some(expected) => assert_eq!(
                expected, &block,
                "{} has drifted from the copy in main.js",
                path
            ),
        }
    }
}

#[test]
fn the_colour_mode_bootstrap_sets_both_classes() {
    let file = crate::assets::WwwAssets::get("main.js").expect("main.js is embedded");
    let src = String::from_utf8_lossy(&file.data);
    for needle in [
        "classList.toggle('dark'",
        "classList.toggle('light'",
        "madmail-light",
        "prefers-color-scheme: dark",
        "--default-mode",
    ] {
        assert!(
            src.contains(needle),
            "the bootstrap no longer contains {}; selecting light stops working \
             if .light is not applied alongside .dark",
            needle
        );
    }
}

/// Public pages, docs, static assets, contact sharing, and `/new` through the
/// real router.
mod router_tour {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request, StatusCode};
    use tower::ServiceExt;

    struct Site {
        app: axum::Router,
        pool: chatmail_db::DbPool,
        _dir: tempfile::TempDir,
    }

    async fn site_with(cfg: AppConfig) -> Site {
        let pool = init_memory_db().await.unwrap();
        chatmail_db::seed_install_defaults(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app_state = Arc::new(AppState::new(dir.path(), pool.clone()));
        app_state.auth.hydrate(&pool).await.unwrap();
        let st = crate::WwwState::new(pool.clone(), app_state, cfg, dir.path());
        Site {
            app: crate::www_router(st),
            pool,
            _dir: dir,
        }
    }

    async fn site() -> Site {
        let mut cfg = AppConfig::default();
        cfg.hostname = Some("mail.example.org".into());
        site_with(cfg).await
    }

    impl Site {
        async fn send(&self, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
            let resp = self.app.clone().oneshot(req).await.unwrap();
            let status = resp.status();
            let headers = resp.headers().clone();
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            (status, headers, String::from_utf8_lossy(&body).into_owned())
        }

        async fn get(&self, uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
            self.send(
                Request::builder()
                    .uri(uri)
                    .header(header::HOST, "mail.example.org")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        }

        async fn post_form(&self, uri: &str, form: &str) -> (StatusCode, String) {
            let (s, _, b) = self
                .send(
                    Request::builder()
                        .method(Method::POST)
                        .uri(uri)
                        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                        .body(Body::from(form.to_string()))
                        .unwrap(),
                )
                .await;
            (s, b)
        }

        async fn post_json(&self, uri: &str, json: &str) -> (StatusCode, String) {
            let (s, _, b) = self
                .send(
                    Request::builder()
                        .method(Method::POST)
                        .uri(uri)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(json.to_string()))
                        .unwrap(),
                )
                .await;
            (s, b)
        }
    }

    #[tokio::test]
    async fn docs_pages_and_redirects() {
        let site = site().await;
        let (status, headers, _) = site.get("/docs").await;
        assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
        assert_eq!(headers[header::LOCATION], "/docs/");
        let (status, _, body) = site.get("/docs/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<html"), "{body}");
        for page in [
            "general", "serve", "database", "docker", "relay", "domain", "tls", "admin",
        ] {
            let (status, _, body) = site.get(&format!("/docs/{page}")).await;
            assert_eq!(status, StatusCode::OK, "/docs/{page}");
            assert!(body.contains("<html"), "/docs/{page}");
        }
        assert_eq!(site.get("/docs/nope").await.0, StatusCode::NOT_FOUND);

        set_setting(&site.pool, settings_keys::LANGUAGE, "fa")
            .await
            .unwrap();
        let (status, _, _) = site.get("/docs/general").await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn app_invite_template_and_catch_all() {
        let site = site().await;
        for uri in [
            "/app",
            "/inv/abc123",
            "/index.html",
            "/info.html",
            "/security.html",
        ] {
            let (status, _, body) = site.get(uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert!(
                body.contains("<html") || body.contains("<!DOCTYPE"),
                "{uri}"
            );
        }
        // An unknown template is a render error (500), not a 404.
        assert_eq!(
            site.get("/nope.html").await.0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(site.get("/no/such/asset").await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn static_assets_have_mime_and_cache_headers() {
        let site = site().await;
        for (path, mime) in [
            ("/main.css", "text/css"),
            ("/main.js", "application/javascript"),
            ("/logo.svg", "image/svg+xml"),
        ] {
            let (status, headers, _) = site.get(path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert_eq!(headers[header::CONTENT_TYPE], mime, "{path}");
            assert_eq!(
                headers[header::CACHE_CONTROL],
                "public, max-age=86400",
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn external_www_dir_serves_live_files_without_caching() {
        let www = tempfile::tempdir().unwrap();
        std::fs::write(www.path().join("index.html"), "<html>custom index</html>").unwrap();
        std::fs::write(www.path().join("site.css"), "body{}").unwrap();
        std::fs::write(www.path().join("pic.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(www.path().join("photo.jpg"), [0xff, 0xd8]).unwrap();
        std::fs::write(www.path().join("favicon.ico"), [0, 0, 1, 0]).unwrap();
        std::fs::write(www.path().join("data.bin"), [1, 2, 3]).unwrap();
        std::fs::write(
            www.path().join("general_docs.html"),
            "<html>legacy docs</html>",
        )
        .unwrap();
        let mut cfg = AppConfig::default();
        cfg.www_dir = Some(www.path().to_path_buf());
        let site = site_with(cfg).await;

        let (status, _, body) = site.get("/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("custom index"), "{body}");
        for (path, mime) in [
            ("/site.css", "text/css"),
            ("/pic.png", "image/png"),
            ("/photo.jpg", "image/jpeg"),
            ("/favicon.ico", "image/x-icon"),
            ("/data.bin", "application/octet-stream"),
        ] {
            let (status, headers, _) = site.get(path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert_eq!(headers[header::CONTENT_TYPE], mime, "{path}");
            assert_eq!(
                headers[header::CACHE_CONTROL],
                "no-cache, must-revalidate",
                "{path}"
            );
        }
        // The embedded tree has docs/en/general.html, so the handler picks that
        // name, then fails to render it from the custom tree, which lacks it.
        // The legacy general_docs.html in the custom tree is never reached.
        let (status, _, _) = site.get("/docs/general").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

        // A localized docs/en page wins over the legacy name.
        std::fs::create_dir_all(www.path().join("docs/en")).unwrap();
        std::fs::write(
            www.path().join("docs/en/general.html"),
            "<html>en docs</html>",
        )
        .unwrap();
        let mut cfg = AppConfig::default();
        cfg.www_dir = Some(www.path().to_path_buf());
        let site = site_with(cfg).await;
        let (_, _, body) = site.get("/docs/general").await;
        assert!(body.contains("en docs"), "{body}");
    }

    #[tokio::test]
    async fn binary_download_only_answers_get() {
        let site = site().await;
        let (status, _, _) = site
            .send(
                Request::builder()
                    .method(Method::HEAD)
                    .uri("/madmail")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        let resp = site
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/madmail")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let disposition = resp.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap();
        assert!(
            disposition.starts_with("attachment; filename="),
            "{disposition}"
        );
        assert_eq!(
            resp.headers()[header::CACHE_CONTROL],
            "no-cache, no-store, must-revalidate"
        );
    }

    #[tokio::test]
    async fn autoconfig_xml_names_the_mail_domain() {
        let site = site().await;
        let (status, headers, body) = site
            .get("/.well-known/autoconfig/mail/config-v1.1.xml")
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/xml"));
        assert!(body.contains("clientConfig"), "{body}");
    }

    #[tokio::test]
    async fn contact_sharing_form_validation_and_view() {
        let site = site().await;
        // Off by default: the pages are hidden.
        assert_eq!(site.get("/share").await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            site.post_form("/share", "url=x").await.0,
            StatusCode::NOT_FOUND
        );

        set_setting(&site.pool, settings_keys::CONTACT_SHARING_ENABLED, "true")
            .await
            .unwrap();
        assert_eq!(site.get("/share").await.0, StatusCode::OK);

        for (form, want) in [
            ("url=", "Invite URL is required"),
            ("url=https%3A%2F%2Fevil.example%2F", "Only Delta Chat"),
            (
                "url=https%3A%2F%2Fi.delta.chat%2F%23abc&slug=ab",
                "at least 3 characters",
            ),
            (
                "url=https%3A%2F%2Fi.delta.chat%2F%23abc&slug=bad%2Fslug",
                "",
            ),
            (
                "url=https%3A%2F%2Fi.delta.chat%2F%23abc&slug=share",
                "reserved",
            ),
        ] {
            let (status, body) = site.post_form("/share", form).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{form}: {body}");
            assert!(body.contains(want), "{form}: {body}");
        }

        let (status, body) = site
            .post_form(
                "/share",
                "url=https%3A%2F%2Fi.delta.chat%2F%23ABCD&name=Alice&slug=aliceteam",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("aliceteam"), "{body}");
        let (status, body) = site
            .post_form(
                "/share",
                "url=https%3A%2F%2Fi.delta.chat%2F%23EFGH&slug=aliceteam",
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("already taken"), "{body}");
        // A random slug when none is given.
        let (status, _) = site
            .post_form("/share", "url=https%3A%2F%2Fi.delta.chat%2F%23IJKL")
            .await;
        assert_eq!(status, StatusCode::OK);

        let (status, _, body) = site.get("/aliceteam").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("ABCD"), "{body}");
    }

    #[tokio::test]
    async fn new_account_token_and_closed_registration() {
        let site = site().await;
        set_setting(&site.pool, settings_keys::REGISTRATION_OPEN, "true")
            .await
            .unwrap();
        let (status, body) = site.post_json("/new", "{}").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("@"), "{body}");

        // An invalid token is refused, by query or body.
        let (status, body) = site.post_json("/new?token=nope", "{}").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, _) = site.post_json("/new", r#"{"token":"nope"}"#).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        set_setting(
            &site.pool,
            settings_keys::REGISTRATION_TOKEN_REQUIRED,
            "true",
        )
        .await
        .unwrap();
        let (status, body) = site.post_json("/new", "{}").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(body.contains("token is required"), "{body}");

        let token = "tour-token-0001";
        chatmail_db::db_execute!(
            &site.pool,
            "INSERT INTO registration_tokens (token, max_uses, used_count, comment) VALUES (?, 1, 0, '')",
            token
        )
        .unwrap();
        let (status, body) = site
            .post_json("/new", &format!(r#"{{"token":"{token}"}}"#))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        delete_setting(&site.pool, settings_keys::REGISTRATION_TOKEN_REQUIRED)
            .await
            .unwrap();
        set_setting(&site.pool, settings_keys::REGISTRATION_OPEN, "false")
            .await
            .unwrap();
        let (status, body) = site.post_json("/new", "{}").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(body.contains("closed"), "{body}");
    }

    #[tokio::test]
    async fn webimap_send_requires_service_and_credentials() {
        let site = site().await;
        let (status, _) = site.post_json("/webimap/send", "{}").await;
        assert_ne!(status, StatusCode::OK);
        set_setting(&site.pool, settings_keys::WEBIMAP_ENABLED, "true")
            .await
            .unwrap();
        set_setting(&site.pool, settings_keys::WEBSMTP_ENABLED, "true")
            .await
            .unwrap();
        let send = r#"{"from":"ghost@example.org","to":["x@example.org"],"body":"hi"}"#;
        let (status, body) = site.post_json("/websmtp/send", send).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        let (status, body) = site
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri("/websmtp/send")
                    .header("X-Email", "ghost@example.org")
                    .header("X-Password", "wrong-password-1")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(send))
                    .unwrap(),
            )
            .await
            .then_status_body();
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    }

    trait StatusBody {
        fn then_status_body(self) -> (StatusCode, String);
    }
    impl StatusBody for (StatusCode, axum::http::HeaderMap, String) {
        fn then_status_body(self) -> (StatusCode, String) {
            (self.0, self.2)
        }
    }
}
