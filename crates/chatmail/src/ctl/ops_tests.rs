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

//! In-process tests for operator CLI commands.

use chatmail_config::cli::{
    DkimCommand, EndpointCacheCommand, FederationCommand, FederationTransportCommand, IrohCommand,
    LanguageCommand, OpenrelayCommand, PortCommand, PortServiceCommand, ProxyCommand,
    ProxySettingCommand, RegistrationCommand, RegistrationTokensCommand, ServiceToggleCommand,
    SharingCommand,
};
use chatmail_config::{Cli, Command};
use chatmail_db::{
    federation_policy_label, get_bool_setting, get_endpoint_override, get_setting, init_sharing_db,
    list_sharing_contacts, settings_keys,
};
use clap::Parser;

use super::dispatch;
use super::test_harness::{
    parse_cli, parse_cli_with_config, setup_ctl_env, write_dkim_test_config,
    write_iroh_test_config, write_plain_imap_test_config, write_ss_test_config,
};

#[tokio::test]
async fn dispatch_registration_open_close() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["registration", "close"]);
    dispatch(&cli).await.unwrap();
    assert!(
        !get_bool_setting(&pool, settings_keys::REGISTRATION_OPEN, true)
            .await
            .unwrap()
    );

    let cli = parse_cli(dir.path(), &["registration", "open"]);
    dispatch(&cli).await.unwrap();
    assert!(
        get_bool_setting(&pool, settings_keys::REGISTRATION_OPEN, false)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn dispatch_openrelay_enable_disable_status() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    // Default: no DB override → denied (file default false).
    let cli = parse_cli(dir.path(), &["openrelay", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Openrelay(OpenrelayCommand::Status))
    ));
    dispatch(&cli).await.unwrap();
    assert!(get_setting(&pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT)
        .await
        .unwrap()
        .is_none());

    let cli = parse_cli(dir.path(), &["openrelay", "enable"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT)
            .await
            .unwrap()
            .as_deref(),
        Some("true")
    );
    assert!(
        get_bool_setting(&pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT, false)
            .await
            .unwrap()
    );

    let cli = parse_cli(dir.path(), &["openrelay", "disable"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT)
            .await
            .unwrap()
            .as_deref(),
        Some("false")
    );
    assert!(
        !get_bool_setting(&pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT, true)
            .await
            .unwrap()
    );
}

/// File `allow_inbound_remote_rcpt true` + CLI disable must force-deny via DB.
#[tokio::test]
async fn dispatch_openrelay_disable_overrides_file_true() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    let config = dir.path().join("openrelay_file_true.conf");
    std::fs::write(
        &config,
        "hostname mail.example.org\nallow_inbound_remote_rcpt true\n",
    )
    .unwrap();

    // No DB key yet — file default is true.
    let cli = parse_cli_with_config(dir.path(), &config, &["openrelay", "status"]);
    dispatch(&cli).await.unwrap();
    assert!(get_setting(&pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT)
        .await
        .unwrap()
        .is_none());

    let cli = parse_cli_with_config(dir.path(), &config, &["openrelay", "disable"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT)
            .await
            .unwrap()
            .as_deref(),
        Some("false")
    );

    // Runtime flag hydrate must match CLI/DB (deny despite file true).
    let cfg = chatmail_config::AppConfig {
        allow_inbound_remote_rcpt: true,
        ..Default::default()
    };
    let flag = chatmail_state::InboundRemoteRcptFlag::new(&cfg);
    flag.hydrate(&pool, &cfg).await.unwrap();
    assert!(
        !flag.allowed(),
        "DB disable must win over file allow_inbound_remote_rcpt true"
    );
}

/// CLI enable must turn on the live flag after hydrate even when file default is false.
#[tokio::test]
async fn dispatch_openrelay_enable_hydrates_allowed() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cfg = chatmail_config::AppConfig::default();
    assert!(!cfg.allow_inbound_remote_rcpt);
    let flag = chatmail_state::InboundRemoteRcptFlag::new(&cfg);
    flag.hydrate(&pool, &cfg).await.unwrap();
    assert!(!flag.allowed());

    let cli = parse_cli(dir.path(), &["openrelay", "enable"]);
    dispatch(&cli).await.unwrap();

    flag.hydrate(&pool, &cfg).await.unwrap();
    assert!(
        flag.allowed(),
        "after openrelay enable + hydrate, inbound remote RCPT must be allowed"
    );

    let cli = parse_cli(dir.path(), &["openrelay", "disable"]);
    dispatch(&cli).await.unwrap();
    flag.hydrate(&pool, &cfg).await.unwrap();
    assert!(!flag.allowed());
}

#[tokio::test]
async fn dispatch_language_set_and_reset() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["language", "set", "fa"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::LANGUAGE)
            .await
            .unwrap()
            .as_deref(),
        Some("fa")
    );

    let cli = parse_cli(dir.path(), &["language", "reset"]);
    dispatch(&cli).await.unwrap();
    assert!(get_setting(&pool, settings_keys::LANGUAGE)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn dispatch_webmail_cors_enable_and_add() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(
        dir.path(),
        &["webmail-cors", "enable", "http://127.0.0.1:5173"],
    );
    dispatch(&cli).await.unwrap();
    assert!(
        get_bool_setting(&pool, settings_keys::WEBIMAP_ENABLED, false)
            .await
            .unwrap()
    );
    assert!(
        get_bool_setting(&pool, settings_keys::WEBSMTP_ENABLED, false)
            .await
            .unwrap()
    );
    let cors = get_setting(&pool, settings_keys::WEBMAIL_CORS_ORIGINS)
        .await
        .unwrap()
        .unwrap_or_default();
    assert!(cors.contains("http://127.0.0.1:5173"));

    let cli = parse_cli(
        dir.path(),
        &["webmail-cors", "add", "http://localhost:5173"],
    );
    dispatch(&cli).await.unwrap();
    let cors = get_setting(&pool, settings_keys::WEBMAIL_CORS_ORIGINS)
        .await
        .unwrap()
        .unwrap_or_default();
    assert!(cors.contains("http://localhost:5173"));
}

#[tokio::test]
async fn dispatch_webmail_cors_enable_without_origin_and_disable() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["webmail-cors", "enable"]);
    dispatch(&cli).await.unwrap();
    assert!(
        get_bool_setting(&pool, settings_keys::WEBIMAP_ENABLED, false)
            .await
            .unwrap()
    );
    assert!(
        get_bool_setting(&pool, settings_keys::WEBSMTP_ENABLED, false)
            .await
            .unwrap()
    );

    let cli = parse_cli(dir.path(), &["webmail-cors", "disable"]);
    dispatch(&cli).await.unwrap();
    assert!(
        !get_bool_setting(&pool, settings_keys::WEBIMAP_ENABLED, true)
            .await
            .unwrap()
    );
    assert!(
        !get_bool_setting(&pool, settings_keys::WEBSMTP_ENABLED, true)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn dispatch_webimap_websmtp_toggle() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["webimap", "enable"]);
    dispatch(&cli).await.unwrap();
    assert!(
        get_bool_setting(&pool, settings_keys::WEBIMAP_ENABLED, false)
            .await
            .unwrap()
    );

    let cli = parse_cli(dir.path(), &["websmtp", "disable"]);
    dispatch(&cli).await.unwrap();
    assert!(
        !get_bool_setting(&pool, settings_keys::WEBSMTP_ENABLED, true)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn dispatch_html_export() {
    let (dir, _args, _db, _pool) = setup_ctl_env().await;
    let dest = dir.path().join("exported-www");
    let dest_s = dest.to_str().unwrap();
    let cli = parse_cli(dir.path(), &["html-export", dest_s]);
    dispatch(&cli).await.unwrap();
    assert!(dest.join("index.html").is_file());
}

#[tokio::test]
async fn dispatch_federation_policy_and_rules() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["federation", "policy", "reject"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(federation_policy_label(&pool).await.unwrap(), "REJECT");

    let cli = parse_cli(dir.path(), &["federation", "block", "evil.example"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(dir.path(), &["federation", "list"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(dir.path(), &["federation", "remove", "evil.example"]);
    dispatch(&cli).await.unwrap();
}

#[tokio::test]
async fn dispatch_federation_silent_dismiss() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["federation", "dismiss", "1.1.1.1"]);
    dispatch(&cli).await.unwrap();

    let count: i64 = chatmail_db::db_fetch_scalar!(
        &pool,
        i64,
        "SELECT COUNT(*) FROM federation_silent_dismiss WHERE domain = '1.1.1.1'"
    )
    .unwrap();
    assert_eq!(count, 1);

    let cli = parse_cli(dir.path(), &["federation", "dismiss-list"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(dir.path(), &["federation", "undismiss", "1.1.1.1"]);
    dispatch(&cli).await.unwrap();

    let count: i64 = chatmail_db::db_fetch_scalar!(
        &pool,
        i64,
        "SELECT COUNT(*) FROM federation_silent_dismiss WHERE domain = '1.1.1.1'"
    )
    .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn dispatch_registration_tokens_create_and_delete() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(
        dir.path(),
        &[
            "registration-tokens",
            "create",
            "--token",
            "test-invite",
            "--max-uses",
            "3",
            "--comment",
            "cli-test",
        ],
    );
    dispatch(&cli).await.unwrap();

    let count: i64 = chatmail_db::db_fetch_scalar!(
        &pool,
        i64,
        "SELECT COUNT(*) FROM registration_tokens WHERE token = 'test-invite'"
    )
    .unwrap();
    assert_eq!(count, 1);

    let cli = parse_cli(dir.path(), &["registration-tokens", "list"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(
        dir.path(),
        &["registration-tokens", "delete", "test-invite"],
    );
    dispatch(&cli).await.unwrap();
}

#[tokio::test]
async fn dispatch_sharing_create_and_remove() {
    let (dir, _args, _db, _pool) = setup_ctl_env().await;
    let sharing_db = dir.path().join("sharing.db");

    let cli = parse_cli(
        dir.path(),
        &[
            "sharing",
            "create",
            "bob",
            "https://i.delta.chat/#ABCDEF",
            "Bob",
        ],
    );
    dispatch(&cli).await.unwrap();
    assert!(sharing_db.is_file());

    let pool = init_sharing_db(&sharing_db).await.unwrap();
    let rows = list_sharing_contacts(&pool).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].slug, "bob");

    let cli = parse_cli(dir.path(), &["sharing", "remove", "bob"]);
    dispatch(&cli).await.unwrap();
    assert!(list_sharing_contacts(&pool).await.unwrap().is_empty());
}

#[tokio::test]
async fn dispatch_sharing_service_toggle_keeps_links() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    let sharing_db = dir.path().join("sharing.db");

    dispatch(&parse_cli(dir.path(), &["sharing", "status"]))
        .await
        .unwrap();
    assert!(get_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED)
        .await
        .unwrap()
        .is_none());
    assert!(!sharing_db.exists());

    dispatch(&parse_cli(dir.path(), &["sharing", "enable"]))
        .await
        .unwrap();
    assert!(
        get_bool_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED, false)
            .await
            .unwrap()
    );
    assert!(!sharing_db.exists(), "enable must not create sharing.db");

    dispatch(&parse_cli(dir.path(), &["sharing", "disable"]))
        .await
        .unwrap();
    assert!(
        !get_bool_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED, true)
            .await
            .unwrap()
    );

    dispatch(&parse_cli(
        dir.path(),
        &[
            "sharing",
            "create",
            "bob",
            "https://i.delta.chat/#ABCDEF",
            "Bob",
        ],
    ))
    .await
    .unwrap();
    assert!(sharing_db.is_file());
    let links = init_sharing_db(&sharing_db).await.unwrap();
    assert_eq!(list_sharing_contacts(&links).await.unwrap().len(), 1);

    dispatch(&parse_cli(dir.path(), &["sharing", "list"]))
        .await
        .unwrap();
    assert!(
        !get_bool_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED, true)
            .await
            .unwrap()
    );
    assert_eq!(list_sharing_contacts(&links).await.unwrap().len(), 1);

    let conf = dir.path().join("share.conf");
    std::fs::write(&conf, "chatmail {\n enable_contact_sharing true\n}\n").unwrap();
    chatmail_db::delete_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED)
        .await
        .unwrap();
    dispatch(&parse_cli_with_config(
        dir.path(),
        &conf,
        &["sharing", "status"],
    ))
    .await
    .unwrap();
    assert!(
        get_setting(&pool, settings_keys::CONTACT_SHARING_ENABLED)
            .await
            .unwrap()
            .is_none(),
        "status must not write a fallback row"
    );
}

#[tokio::test]
async fn dispatch_iroh_not_configured_status_and_enable_guard() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["iroh", "status"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(dir.path(), &["iroh", "disable"]);
    dispatch(&cli).await.unwrap();
    assert!(!get_bool_setting(&pool, settings_keys::IROH_ENABLED, true)
        .await
        .unwrap());

    let cli = parse_cli(dir.path(), &["iroh", "enable"]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("not configured"));
}

#[tokio::test]
async fn dispatch_iroh_configured_enable_disable() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    let config = write_iroh_test_config(dir.path());

    let cli = parse_cli_with_config(dir.path(), &config, &["iroh", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Iroh {
            cmd: Some(IrohCommand::Status)
        })
    ));
    dispatch(&cli).await.unwrap();

    let cli = parse_cli_with_config(dir.path(), &config, &["iroh", "disable"]);
    dispatch(&cli).await.unwrap();
    assert!(!get_bool_setting(&pool, settings_keys::IROH_ENABLED, true)
        .await
        .unwrap());

    let cli = parse_cli_with_config(dir.path(), &config, &["iroh", "enable"]);
    dispatch(&cli).await.unwrap();
    assert!(get_bool_setting(&pool, settings_keys::IROH_ENABLED, false)
        .await
        .unwrap());
}

#[tokio::test]
async fn dispatch_iroh_install_writes_config_and_enables() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    let config = write_plain_imap_test_config(dir.path());
    let before = std::fs::read_to_string(&config).unwrap();
    assert!(!before.contains("iroh_relay_url"));

    let cli = parse_cli_with_config(dir.path(), &config, &["iroh", "install"]);
    dispatch(&cli).await.unwrap();

    let after = std::fs::read_to_string(&config).unwrap();
    assert!(
        after.contains("iroh_relay_url"),
        "install should add iroh_relay_url: {after}"
    );
    assert!(get_bool_setting(&pool, settings_keys::IROH_ENABLED, false)
        .await
        .unwrap());

    // Second install is idempotent and keeps toggle on.
    let cli = parse_cli_with_config(dir.path(), &config, &["iroh", "install"]);
    dispatch(&cli).await.unwrap();
    let after2 = std::fs::read_to_string(&config).unwrap();
    assert_eq!(
        after.matches("iroh_relay_url").count(),
        after2.matches("iroh_relay_url").count()
    );
}

#[tokio::test]
async fn dispatch_dkim_show_creates_key_and_txt() {
    let (dir, _args, _db, _pool) = setup_ctl_env().await;
    let config = write_dkim_test_config(dir.path());
    let private = dir.path().join("dkim").join("default.private");
    let txt = dir.path().join("dkim").join("default.txt");
    assert!(!private.is_file());

    let cli = parse_cli_with_config(dir.path(), &config, &["dkim", "show"]);
    dispatch(&cli).await.unwrap();

    assert!(private.is_file(), "dkim show should create the private key");
    let record = std::fs::read_to_string(&txt).unwrap();
    assert!(
        record.starts_with("v=DKIM1; k=rsa; p="),
        "unexpected TXT: {record}"
    );
    assert!(
        !record.trim().contains('\n'),
        "TXT file must be a single DNS line"
    );

    let first = std::fs::read(&private).unwrap();
    let cli = parse_cli_with_config(dir.path(), &config, &["dkim"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        first,
        std::fs::read(&private).unwrap(),
        "second show must reuse the existing key"
    );
}

#[tokio::test]
async fn dispatch_dkim_show_skips_ip_literal() {
    let (dir, _args, _db, _pool) = setup_ctl_env().await;
    let cli = parse_cli(dir.path(), &["dkim", "show"]);
    dispatch(&cli).await.unwrap();
    assert!(
        !dir.path().join("dkim").join("default.private").is_file(),
        "IP d= must not generate a signing key"
    );
}

#[tokio::test]
async fn dispatch_proxy_not_configured_status_and_enable_guard() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["proxy", "status"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(dir.path(), &["proxy", "disable"]);
    dispatch(&cli).await.unwrap();
    assert!(!get_bool_setting(&pool, settings_keys::SS_ENABLED, true)
        .await
        .unwrap());

    let cli = parse_cli(dir.path(), &["proxy", "enable"]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("not configured"));
}

#[tokio::test]
async fn dispatch_proxy_configured_toggle_and_settings() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    let config = write_ss_test_config(dir.path());

    let cli = parse_cli_with_config(dir.path(), &config, &["proxy", "status"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli_with_config(dir.path(), &config, &["proxy", "disable"]);
    dispatch(&cli).await.unwrap();
    assert!(!get_bool_setting(&pool, settings_keys::SS_ENABLED, true)
        .await
        .unwrap());

    let cli = parse_cli_with_config(dir.path(), &config, &["proxy", "enable"]);
    dispatch(&cli).await.unwrap();
    assert!(get_bool_setting(&pool, settings_keys::SS_ENABLED, false)
        .await
        .unwrap());

    let cli = parse_cli_with_config(
        dir.path(),
        &config,
        &["proxy", "cipher", "set", "chacha20-ietf-poly1305"],
    );
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::SS_CIPHER)
            .await
            .unwrap()
            .as_deref(),
        Some("chacha20-ietf-poly1305")
    );

    let cli = parse_cli_with_config(dir.path(), &config, &["proxy", "cipher", "reset"]);
    dispatch(&cli).await.unwrap();
    assert!(get_setting(&pool, settings_keys::SS_CIPHER)
        .await
        .unwrap()
        .is_none());

    let cli = parse_cli_with_config(
        dir.path(),
        &config,
        &["proxy", "password", "set", "new-pass"],
    );
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::SS_PASSWORD)
            .await
            .unwrap()
            .as_deref(),
        Some("new-pass")
    );

    let cli = parse_cli_with_config(dir.path(), &config, &["proxy", "password", "reset"]);
    dispatch(&cli).await.unwrap();
    assert!(get_setting(&pool, settings_keys::SS_PASSWORD)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn dispatch_proxy_cipher_rejects_invalid() {
    let (dir, _args, _db, _pool) = setup_ctl_env().await;
    let config = write_ss_test_config(dir.path());

    let cli = parse_cli_with_config(dir.path(), &config, &["proxy", "cipher", "set", "rc4-md5"]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("unsupported shadowsocks cipher"));
}

#[tokio::test]
async fn dispatch_port_http_enable_disable() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["port", "http", "disable"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::HTTP_ENABLED)
            .await
            .unwrap()
            .as_deref(),
        Some("false")
    );

    let cli = parse_cli(dir.path(), &["port", "http", "enable"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::HTTP_ENABLED)
            .await
            .unwrap()
            .as_deref(),
        Some("true")
    );

    let cli = parse_cli(dir.path(), &["port", "https", "disable"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::HTTPS_ENABLED)
            .await
            .unwrap()
            .as_deref(),
        Some("false")
    );
}

#[tokio::test]
async fn dispatch_port_set_and_reset() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(dir.path(), &["port", "imap", "set", "1143"]);
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::IMAP_PORT)
            .await
            .unwrap()
            .as_deref(),
        Some("1143")
    );

    let cli = parse_cli(dir.path(), &["port", "imap", "reset"]);
    dispatch(&cli).await.unwrap();
    assert!(get_setting(&pool, settings_keys::IMAP_PORT)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn dispatch_endpoint_cache_crud() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(
        dir.path(),
        &[
            "endpoint-cache",
            "set",
            "mx.example.org",
            "127.0.0.1",
            "test",
        ],
    );
    dispatch(&cli).await.unwrap();
    let row = get_endpoint_override(&pool, "mx.example.org")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.target_host, "127.0.0.1");

    let cli = parse_cli(dir.path(), &["endpoint-cache", "get", "mx.example.org"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(dir.path(), &["endpoint-cache", "remove", "mx.example.org"]);
    dispatch(&cli).await.unwrap();
    assert!(get_endpoint_override(&pool, "mx.example.org")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn dispatch_federation_transport_set_persists() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(
        dir.path(),
        &["federation", "transport", "set", "http", "block"],
    );
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::FEDERATION_TRANSPORT_HTTP)
            .await
            .unwrap()
            .as_deref(),
        Some("block")
    );
    assert!(
        get_setting(&pool, settings_keys::FEDERATION_TRANSPORT_HTTPS)
            .await
            .unwrap()
            .is_none()
    );

    let cli = parse_cli(
        dir.path(),
        &["federation", "transport", "set", "smtp", "nope"],
    );
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("allow") || err.contains("block"), "{err}");

    let cli = parse_cli(dir.path(), &["federation", "transport"]);
    dispatch(&cli).await.unwrap();

    let cli = parse_cli(
        dir.path(),
        &["federation", "transport", "set", "smtp", "inherit"],
    );
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("--domain"), "{err}");
}

#[tokio::test]
async fn dispatch_federation_transport_domain_override_persists() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;

    let cli = parse_cli(
        dir.path(),
        &[
            "federation",
            "transport",
            "set",
            "http",
            "block",
            "--domain",
            "Evil.TEST",
        ],
    );
    dispatch(&cli).await.unwrap();
    let stored = get_setting(&pool, settings_keys::FEDERATION_TRANSPORT_DOMAINS)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored, r#"{"evil.test":{"http":"block"}}"#);
    assert!(get_setting(&pool, settings_keys::FEDERATION_TRANSPORT_HTTP)
        .await
        .unwrap()
        .is_none());

    let cli = parse_cli(
        dir.path(),
        &[
            "federation",
            "transport",
            "set",
            "http",
            "inherit",
            "--domain",
            "evil.test",
        ],
    );
    dispatch(&cli).await.unwrap();
    assert!(
        get_setting(&pool, settings_keys::FEDERATION_TRANSPORT_DOMAINS)
            .await
            .unwrap()
            .is_none()
    );

    let cli = parse_cli(
        dir.path(),
        &["federation", "transport", "status", "not a domain"],
    );
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("destination domain"), "{err}");
}

#[tokio::test]
async fn dispatch_status_shows_registered_users() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    chatmail_db::passwords::create_user(&pool, "u@x.org", "bcrypt:test")
        .await
        .unwrap();

    let cli = parse_cli(dir.path(), &["status"]);
    dispatch(&cli).await.unwrap();
}

#[test]
fn cli_language_and_registration_parse() {
    let cli = parse_cli(std::path::Path::new("/tmp"), &["language", "set", "ru"]);
    assert!(matches!(
        cli.command,
        Some(Command::Language {
            command: Some(LanguageCommand::Set { lang })
        }) if lang == "ru"
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["registration", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Registration(RegistrationCommand::Status))
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["webimap", "disable"]);
    assert!(matches!(
        cli.command,
        Some(Command::Webimap(ServiceToggleCommand::Disable))
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &["federation", "policy", "accept"],
    );
    assert!(matches!(
        cli.command,
        Some(Command::Federation(FederationCommand::Policy {
            policy
        })) if policy == "accept"
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &["federation", "transport", "set", "http", "block"],
    );
    assert!(matches!(
        cli.command,
        Some(Command::Federation(FederationCommand::Transport {
            cmd: Some(FederationTransportCommand::Set { transport, mode, domain: None })
        })) if transport == "http" && mode == "block"
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &[
            "federation",
            "transport",
            "set",
            "smtp",
            "inherit",
            "--domain",
            "evil.test",
        ],
    );
    assert!(matches!(
        cli.command,
        Some(Command::Federation(FederationCommand::Transport {
            cmd: Some(FederationTransportCommand::Set { transport, mode, domain: Some(domain) })
        })) if transport == "smtp" && mode == "inherit" && domain == "evil.test"
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &["federation", "transport", "status", "evil.test"],
    );
    assert!(matches!(
        cli.command,
        Some(Command::Federation(FederationCommand::Transport {
            cmd: Some(FederationTransportCommand::Status { domain: Some(domain) })
        })) if domain == "evil.test"
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["federation", "failures"]);
    assert!(matches!(
        cli.command,
        Some(Command::Federation(FederationCommand::Failures { since, domain: None }))
            if since == "24h"
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &[
            "federation",
            "failures",
            "--since",
            "7d",
            "--domain",
            "peer.test",
        ],
    );
    assert!(matches!(
        cli.command,
        Some(Command::Federation(FederationCommand::Failures { since, domain: Some(domain) }))
            if since == "7d" && domain == "peer.test"
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &["registration-tokens", "create", "--max-uses", "5"],
    );
    assert!(matches!(
        cli.command,
        Some(Command::RegistrationTokens(
            RegistrationTokensCommand::Create { max_uses: 5, .. }
        ))
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["sharing", "list"]);
    assert!(matches!(
        cli.command,
        Some(Command::Sharing(SharingCommand::List))
    ));
    let cli = parse_cli(std::path::Path::new("/tmp"), &["sharing", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Sharing(SharingCommand::Status))
    ));
    let cli = parse_cli(std::path::Path::new("/tmp"), &["sharing", "enable"]);
    assert!(matches!(
        cli.command,
        Some(Command::Sharing(SharingCommand::Enable))
    ));
    let cli = parse_cli(std::path::Path::new("/tmp"), &["sharing", "disable"]);
    assert!(matches!(
        cli.command,
        Some(Command::Sharing(SharingCommand::Disable))
    ));

    let cli = Cli::try_parse_from(["chatmail", "status", "--details"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Status { details: true })
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &["port", "https", "set", "8443"],
    );
    assert!(matches!(
        cli.command,
        Some(Command::Port(PortCommand::Https(PortServiceCommand::Set {
            port
        }))) if port == "8443"
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["port", "http", "disable"]);
    assert!(matches!(
        cli.command,
        Some(Command::Port(PortCommand::Http(
            PortServiceCommand::Disable
        )))
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["port", "https", "enable"]);
    assert!(matches!(
        cli.command,
        Some(Command::Port(PortCommand::Https(
            PortServiceCommand::Enable
        )))
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &["endpoint-cache", "set", "a.example", "b.example"],
    );
    assert!(matches!(
        cli.command,
        Some(Command::EndpointCache(EndpointCacheCommand::Set {
            lookup_key,
            target_host,
            ..
        })) if lookup_key == "a.example" && target_host == "b.example"
    ));

    let cli = Cli::try_parse_from(["chatmail", "reload", "--insecure"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Reload { insecure: true, .. })
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["dkim"]);
    assert!(matches!(cli.command, Some(Command::Dkim { cmd: None })));
    let cli = parse_cli(std::path::Path::new("/tmp"), &["dkim", "show"]);
    assert!(matches!(
        cli.command,
        Some(Command::Dkim {
            cmd: Some(DkimCommand::Show)
        })
    ));
    let cli = parse_cli(std::path::Path::new("/tmp"), &["dkim", "check"]);
    assert!(matches!(
        cli.command,
        Some(Command::Dkim {
            cmd: Some(DkimCommand::Check)
        })
    ));
    let cli = parse_cli(std::path::Path::new("/tmp"), &["dkim", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Dkim {
            cmd: Some(DkimCommand::Status)
        })
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["iroh", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Iroh {
            cmd: Some(IrohCommand::Status)
        })
    ));
    let cli = parse_cli(std::path::Path::new("/tmp"), &["iroh", "install"]);
    assert!(matches!(
        cli.command,
        Some(Command::Iroh {
            cmd: Some(IrohCommand::Install)
        })
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["proxy", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Proxy {
            cmd: Some(ProxyCommand::Status)
        })
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["proxy", "enable"]);
    assert!(matches!(
        cli.command,
        Some(Command::Proxy {
            cmd: Some(ProxyCommand::Enable)
        })
    ));

    let cli = parse_cli(std::path::Path::new("/tmp"), &["pr", "status"]);
    assert!(matches!(
        cli.command,
        Some(Command::Proxy {
            cmd: Some(ProxyCommand::Status)
        })
    ));

    let cli = parse_cli(
        std::path::Path::new("/tmp"),
        &["proxy", "cipher", "set", "aes-256-gcm"],
    );
    assert!(matches!(
        cli.command,
        Some(Command::Proxy {
            cmd: Some(ProxyCommand::Cipher {
                cmd: Some(ProxySettingCommand::Set { value })
            })
        }) if value == "aes-256-gcm"
    ));
}

#[tokio::test]
async fn deployment_file_blocks_admin_enable_and_compound_size_without_partial_write() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    let config = dir.path().join("protected.toml");
    std::fs::write(
        &config,
        "admin_web_enabled = false\nmax_message_size = \"10M\"\n",
    )
    .unwrap();
    let cli = parse_cli_with_config(dir.path(), &config, &["admin-web", "enable"]);
    assert!(dispatch(&cli)
        .await
        .unwrap_err()
        .to_string()
        .contains("configuration_locked"));
    let before = get_setting(&pool, settings_keys::APPENDLIMIT)
        .await
        .unwrap();
    let cli = parse_cli_with_config(dir.path(), &config, &["message-size", "set", "20M"]);
    assert!(dispatch(&cli)
        .await
        .unwrap_err()
        .to_string()
        .contains("configuration_locked"));
    assert_eq!(
        before,
        get_setting(&pool, settings_keys::APPENDLIMIT)
            .await
            .unwrap()
    );
    assert!(get_setting(&pool, settings_keys::ADMIN_WEB_ENABLED)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn dispatch_websocket_bridge_toggle() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    assert!(
        !get_bool_setting(&pool, settings_keys::WEBSOCKET_BRIDGE_ENABLED, false)
            .await
            .unwrap()
    );
    for (action, expected) in [("enable", true), ("disable", false)] {
        let cli = parse_cli(dir.path(), &["websocket-bridge", action]);
        dispatch(&cli).await.unwrap();
        assert_eq!(
            get_bool_setting(&pool, settings_keys::WEBSOCKET_BRIDGE_ENABLED, !expected)
                .await
                .unwrap(),
            expected
        );
    }
    dispatch(&parse_cli(dir.path(), &["websocket-bridge", "status"]))
        .await
        .unwrap();
}

/// Proxy settings follow the general rule (#219): `chatmail { ss_* }` directives are
/// file defaults the CLI may override; a `settings { }` value protects only its key.
#[tokio::test]
async fn proxy_settings_protected_only_by_explicit_settings_block() {
    let (dir, _args, _db, pool) = setup_ctl_env().await;
    let config = dir.path().join("proxy_protected.conf");
    std::fs::write(
        &config,
        "chatmail tcp://0.0.0.0:80 {\n    mail_domain test.example\n    ss_addr 0.0.0.0:8388\n    ss_cipher aes-128-gcm\n}\nsettings {\n    ss_password operator-pass\n}\n",
    )
    .unwrap();
    for args in [
        &["proxy", "password", "set", "new-pass"][..],
        &["proxy", "password", "reset"][..],
    ] {
        let cli = parse_cli_with_config(dir.path(), &config, args);
        let err = dispatch(&cli).await.unwrap_err().to_string();
        assert!(err.contains("configuration_locked"), "{args:?}: {err}");
    }
    assert!(
        chatmail_db::settings::get_stored_setting(&pool, settings_keys::SS_PASSWORD)
            .await
            .unwrap()
            .is_none()
    );
    let cli = parse_cli_with_config(
        dir.path(),
        &config,
        &["proxy", "cipher", "set", "chacha20-ietf-poly1305"],
    );
    dispatch(&cli).await.unwrap();
    assert_eq!(
        get_setting(&pool, settings_keys::SS_CIPHER)
            .await
            .unwrap()
            .as_deref(),
        Some("chacha20-ietf-poly1305")
    );
    let cli = parse_cli_with_config(dir.path(), &config, &["proxy", "status"]);
    dispatch(&cli).await.unwrap();
}
