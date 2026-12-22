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

//! Admin settings — Madmail `AllSettingsHandler` + `GenericSettingHandler`.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{json, Value};

use chatmail_config::{
    format_data_size, parse_bool_str, parse_duration, turn_relay_ports::TurnRelayPortRange,
    AppConfig,
};
use chatmail_db::{
    delete_setting, format_retention_days, get_bool_setting, get_setting, set_setting,
    settings_keys, DbPool, DEFAULT_RETENTION_DAYS,
};

use super::{status_storage::db_err, AdminResult};
use crate::AdminState;

/// Build the full settings snapshot (admin-web `AllSettings` type).
pub async fn all_settings(st: &AdminState, method: &str) -> AdminResult {
    if method != "GET" {
        return Err((405, "use GET".into()));
    }

    let pool = &st.pool;

    let registration = if get_bool_setting(
        pool,
        settings_keys::REGISTRATION_OPEN,
        chatmail_db::REGISTRATION_OPEN_DEFAULT,
    )
    .await
    .map_err(db_err)?
    {
        "open"
    } else {
        "closed"
    };

    let jit_registration = if get_bool_setting(
        pool,
        settings_keys::JIT_REGISTRATION_ENABLED,
        chatmail_db::JIT_REGISTRATION_ENABLED_DEFAULT,
    )
    .await
    .map_err(db_err)?
    {
        "enabled"
    } else {
        "disabled"
    };

    let turn_enabled = if get_bool_setting(pool, settings_keys::TURN_ENABLED, true)
        .await
        .map_err(db_err)?
    {
        "enabled"
    } else {
        "disabled"
    };

    let federation_enabled = get_bool_setting(pool, settings_keys::FEDERATION_ENABLED, false)
        .await
        .map_err(db_err)?;

    let federation_policy = chatmail_db::federation_policy_label(pool)
        .await
        .map_err(db_err)?;

    let (ss_enabled, ss_ws_enabled, ss_grpc_enabled, ss_port, ss_cipher, ss_pass, shadowsocks_url) =
        super::proxy::shadowsocks_settings_snapshot(st).await?;

    let mut body = serde_json::Map::new();
    body.insert("registration".into(), json!(registration));
    body.insert("jit_registration".into(), json!(jit_registration));
    body.insert("turn_enabled".into(), json!(turn_enabled));
    body.insert(
        "iroh_enabled".into(),
        json!(get_toggle(pool, settings_keys::IROH_ENABLED, true).await?),
    );
    body.insert(
        "push_enabled".into(),
        json!(get_toggle(pool, settings_keys::PUSH_ENABLED, false).await?),
    );
    body.insert(
        "push_notify_url".into(),
        json!(chatmail_push::notify_url(pool).await.map_err(db_err)?),
    );
    let push_mode = chatmail_push::push_mode(pool).await.map_err(db_err)?;
    body.insert("push_mode".into(), json!(push_mode.as_str()));
    body.insert("ss_enabled".into(), json!(ss_enabled));
    body.insert(
        "auto_purge_seen_enabled".into(),
        json!(get_toggle_disabled_default(pool, settings_keys::AUTO_PURGE_SEEN).await?),
    );
    body.insert(
        "message_retention_enabled".into(),
        json!(get_toggle_disabled_default(pool, settings_keys::MESSAGE_RETENTION_ENABLED).await?),
    );
    insert_setting(
        &mut body,
        "message_retention",
        setting_value(
            pool,
            settings_keys::MESSAGE_RETENTION,
            &format_retention_days(DEFAULT_RETENTION_DAYS),
        )
        .await?,
    );
    body.insert(
        "admin_web_enabled".into(),
        json!(get_toggle_disabled_default(pool, settings_keys::ADMIN_WEB_ENABLED).await?),
    );
    body.insert(
        "websocket_bridge_enabled".into(),
        json!(if get_bool_setting(
            pool,
            settings_keys::WEBSOCKET_BRIDGE_ENABLED,
            st.file_config.websocket_bridge_enabled
        )
        .await
        .map_err(db_err)?
        {
            "enabled"
        } else {
            "disabled"
        }),
    );
    body.insert(
        "contact_sharing_enabled".into(),
        json!(if get_bool_setting(
            pool,
            settings_keys::CONTACT_SHARING_ENABLED,
            st.file_config.enable_contact_sharing
        )
        .await
        .map_err(db_err)?
        {
            "enabled"
        } else {
            "disabled"
        }),
    );
    body.insert(
        "webimap_enabled".into(),
        json!(get_toggle_disabled_default(pool, settings_keys::WEBIMAP_ENABLED).await?),
    );
    body.insert(
        "websmtp_enabled".into(),
        json!(get_toggle_disabled_default(pool, settings_keys::WEBSMTP_ENABLED).await?),
    );
    body.insert(
        "registration_token_required".into(),
        json!(get_toggle_disabled_default(pool, settings_keys::REGISTRATION_TOKEN_REQUIRED).await?),
    );
    body.insert("federation_enabled".into(), json!(federation_enabled));
    body.insert("federation_policy".into(), json!(federation_policy));
    body.insert(
        "allow_inbound_remote_rcpt".into(),
        json!(get_toggle_disabled_default(pool, settings_keys::ALLOW_INBOUND_REMOTE_RCPT).await?),
    );
    // Live flags, so the panel shows what the listener is actually doing.
    body.insert("shared_port_imap".into(), json!(st.app.shared_port.imap()));
    body.insert("shared_port_smtp".into(), json!(st.app.shared_port.smtp()));

    insert_setting(
        &mut body,
        "smtp_port",
        setting_value(pool, settings_keys::SMTP_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "submission_port",
        setting_value(pool, settings_keys::SUBMISSION_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "submission_tls_port",
        setting_value(pool, settings_keys::SUBMISSION_TLS_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "imap_port",
        setting_value(pool, settings_keys::IMAP_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "imap_tls_port",
        setting_value(pool, settings_keys::IMAP_TLS_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "turn_port",
        setting_value(pool, settings_keys::TURN_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "sasl_port",
        setting_value(pool, settings_keys::SASL_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "iroh_port",
        setting_value(pool, settings_keys::IROH_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "ss_port",
        setting_value(pool, settings_keys::SS_PORT, &ss_port).await?,
    );
    insert_setting(
        &mut body,
        "ss_ws_port",
        setting_value(pool, settings_keys::SS_WS_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "ss_grpc_port",
        setting_value(pool, settings_keys::SS_GRPC_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "http_port",
        setting_value(pool, settings_keys::HTTP_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "https_port",
        setting_value(pool, settings_keys::HTTPS_PORT, "").await?,
    );

    body.insert(
        "smtp_access".into(),
        json!(port_access(pool, settings_keys::SMTP_LOCAL_ONLY).await?),
    );
    body.insert(
        "submission_access".into(),
        json!(port_access(pool, settings_keys::SUBMISSION_LOCAL_ONLY).await?),
    );
    body.insert(
        "submission_tls_access".into(),
        json!(port_access(pool, settings_keys::SUBMISSION_TLS_LOCAL_ONLY).await?),
    );
    body.insert(
        "imap_access".into(),
        json!(port_access(pool, settings_keys::IMAP_LOCAL_ONLY).await?),
    );
    body.insert(
        "imap_tls_access".into(),
        json!(port_access(pool, settings_keys::IMAP_TLS_LOCAL_ONLY).await?),
    );
    body.insert(
        "turn_access".into(),
        json!(port_access(pool, settings_keys::TURN_LOCAL_ONLY).await?),
    );
    body.insert(
        "sasl_access".into(),
        json!(port_access(pool, settings_keys::SASL_LOCAL_ONLY).await?),
    );
    body.insert(
        "iroh_access".into(),
        json!(port_access(pool, settings_keys::IROH_LOCAL_ONLY).await?),
    );
    body.insert(
        "http_access".into(),
        json!(port_access(pool, settings_keys::HTTP_LOCAL_ONLY).await?),
    );
    body.insert(
        "https_access".into(),
        json!(port_access(pool, settings_keys::HTTPS_LOCAL_ONLY).await?),
    );

    insert_setting(
        &mut body,
        "smtp_hostname",
        setting_value(pool, settings_keys::SMTP_HOSTNAME, "").await?,
    );
    insert_setting(
        &mut body,
        "turn_realm",
        setting_value(pool, settings_keys::TURN_REALM, "").await?,
    );
    insert_setting(
        &mut body,
        "turn_secret",
        setting_value(pool, settings_keys::TURN_SECRET, "").await?,
    );
    insert_setting(
        &mut body,
        "turn_relay_ip",
        setting_value(pool, settings_keys::TURN_RELAY_IP, "").await?,
    );
    let file_relay = st.file_config.effective_turn_relay_port_range();
    insert_setting(
        &mut body,
        "turn_relay_port_min",
        setting_value(
            pool,
            settings_keys::TURN_RELAY_PORT_MIN,
            &file_relay.min.to_string(),
        )
        .await?,
    );
    insert_setting(
        &mut body,
        "turn_relay_port_max",
        setting_value(
            pool,
            settings_keys::TURN_RELAY_PORT_MAX,
            &file_relay.max.to_string(),
        )
        .await?,
    );
    insert_setting(
        &mut body,
        "turn_ttl",
        setting_value(pool, settings_keys::TURN_TTL, "").await?,
    );
    insert_setting(
        &mut body,
        "iroh_relay_url",
        setting_value(pool, settings_keys::IROH_RELAY_URL, "").await?,
    );
    insert_setting(
        &mut body,
        "ss_cipher",
        setting_value(pool, settings_keys::SS_CIPHER, &ss_cipher).await?,
    );
    insert_setting(
        &mut body,
        "ss_password",
        setting_value(pool, settings_keys::SS_PASSWORD, &ss_pass).await?,
    );
    body.insert("shadowsocks_url".into(), json!(shadowsocks_url));

    body.insert("ss_ws_enabled".into(), json!(ss_ws_enabled));
    body.insert("ss_grpc_enabled".into(), json!(ss_grpc_enabled));
    body.insert("http_proxy_enabled".into(), json!("disabled"));

    insert_setting(
        &mut body,
        "http_proxy_port",
        setting_value(pool, settings_keys::HTTP_PROXY_PORT, "").await?,
    );
    insert_setting(
        &mut body,
        "http_proxy_path",
        setting_value(pool, settings_keys::HTTP_PROXY_PATH, "").await?,
    );
    insert_setting(
        &mut body,
        "http_proxy_username",
        setting_value(pool, settings_keys::HTTP_PROXY_USERNAME, "").await?,
    );
    insert_setting(
        &mut body,
        "http_proxy_password",
        setting_value(pool, settings_keys::HTTP_PROXY_PASSWORD, "").await?,
    );

    insert_setting(
        &mut body,
        "admin_path",
        setting_value(pool, settings_keys::ADMIN_PATH, "").await?,
    );
    insert_setting(
        &mut body,
        "admin_web_path",
        setting_value(
            pool,
            settings_keys::ADMIN_WEB_PATH,
            chatmail_admin_web::DEFAULT_ADMIN_WEB_PATH,
        )
        .await?,
    );
    insert_setting(
        &mut body,
        "dclogin_imap_security",
        setting_value(pool, settings_keys::DCLOGIN_IMAP_SECURITY, "ssl").await?,
    );
    insert_setting(
        &mut body,
        "dclogin_smtp_security",
        setting_value(pool, settings_keys::DCLOGIN_SMTP_SECURITY, "ssl").await?,
    );
    insert_setting(
        &mut body,
        "language",
        setting_value(pool, settings_keys::LANGUAGE, "en").await?,
    );
    insert_setting(
        &mut body,
        "webmail_cors_origins",
        setting_value(pool, settings_keys::WEBMAIL_CORS_ORIGINS, "").await?,
    );
    insert_setting(
        &mut body,
        "appendlimit",
        setting_value(pool, settings_keys::APPENDLIMIT, "").await?,
    );
    insert_setting(
        &mut body,
        "max_message_size",
        setting_value(pool, settings_keys::MAX_MESSAGE_SIZE, "").await?,
    );
    insert_setting(
        &mut body,
        "max_federation_size",
        setting_value(pool, settings_keys::MAX_FEDERATION_SIZE, "").await?,
    );
    let effective = st.app.message_size.effective();
    insert_setting(
        &mut body,
        "message_size_effective",
        json!(format_data_size(effective)),
    );
    insert_setting(&mut body, "message_size_effective_bytes", json!(effective));
    let federation_effective = st.app.federation_size.effective();
    insert_setting(
        &mut body,
        "federation_size_effective",
        json!(format_data_size(federation_effective)),
    );
    insert_setting(
        &mut body,
        "federation_size_effective_bytes",
        json!(federation_effective),
    );

    let mut sources = serde_json::Map::new();
    for (name, key) in chatmail_config::settings_policy::SETTINGS {
        let stored = chatmail_db::settings::get_stored_setting(pool, key)
            .await
            .map_err(db_err)?;
        let protected = pool.policy().0.get(*key);
        let source = protected
            .map(|p| p.source.as_str())
            .unwrap_or(if stored.is_some() {
                "database"
            } else {
                "default"
            });
        sources.insert((*name).into(), json!({ "source": source, "locked": protected.is_some(), "database_value_present": stored.is_some() }));
    }
    body.insert("configuration_sources".into(), Value::Object(sources));
    Ok((200, Some(Value::Object(body))))
}

fn insert_setting(map: &mut serde_json::Map<String, Value>, key: &str, value: Value) {
    map.insert(key.into(), value);
}

/// Toggle with default `"enabled"` when key missing (`getToggle` in Go).
async fn get_toggle(pool: &DbPool, key: &str, default_on: bool) -> Result<String, (u16, String)> {
    match get_setting(pool, key).await.map_err(db_err)? {
        None => Ok(if default_on {
            "enabled".into()
        } else {
            "disabled".into()
        }),
        Some(v) => Ok(if parse_bool_str(&v) {
            "enabled".into()
        } else {
            "disabled".into()
        }),
    }
}

/// Toggle with default `"disabled"` when key missing (`getToggleDisabledDefault` in Go).
async fn get_toggle_disabled_default(pool: &DbPool, key: &str) -> Result<String, (u16, String)> {
    match get_setting(pool, key).await.map_err(db_err)? {
        None => Ok("disabled".into()),
        Some(v) => Ok(if parse_bool_str(&v) {
            "enabled".into()
        } else {
            "disabled".into()
        }),
    }
}

/// Effective path of the other admin mount (protected value, DB row, file
/// directive, then default), normalized the way the router mounts it.
async fn effective_other_admin_path(
    st: &AdminState,
    db_key: &str,
) -> Result<String, (u16, String)> {
    let (name, other_key, field, default) = if db_key == settings_keys::ADMIN_PATH {
        (
            "admin_web_path",
            settings_keys::ADMIN_WEB_PATH,
            &st.file_config.admin_web_path,
            "/admin",
        )
    } else {
        (
            "admin_path",
            settings_keys::ADMIN_PATH,
            &st.file_config.admin_path,
            "/api/admin",
        )
    };
    let raw = get_setting(&st.pool, other_key)
        .await
        .map_err(db_err)?
        .filter(|v| !v.is_empty())
        .or_else(|| field.clone())
        .unwrap_or_else(|| default.into());
    chatmail_config::settings_policy::validate(name, &raw).map_err(|e| (400, e.to_string()))
}

/// Whether a database row exists for `key`, ignoring deployment-protected values.
async fn stored_setting_present(pool: &DbPool, key: &str) -> Result<bool, (u16, String)> {
    Ok(chatmail_db::settings::get_stored_setting(pool, key)
        .await
        .map_err(db_err)?
        .is_some())
}

/// `settingValueResponse` — `value` is the effective value (a protected file or
/// environment value first); `is_set` is true only when a row is stored in the DB.
async fn setting_value(
    pool: &DbPool,
    key: &str,
    active_default: &str,
) -> Result<Value, (u16, String)> {
    let is_set = stored_setting_present(pool, key).await?;
    let value = get_setting(pool, key)
        .await
        .map_err(db_err)?
        .unwrap_or_else(|| active_default.to_string());
    Ok(json!({
        "key": key,
        "value": value,
        "is_set": is_set,
        "restart_required": false
    }))
}

/// `"public"` unless `__*_LOCAL_ONLY__` is `"true"`.
async fn port_access(pool: &DbPool, key: &str) -> Result<String, (u16, String)> {
    let local = get_bool_setting(pool, key, false).await.map_err(db_err)?;
    Ok(if local { "local" } else { "public" }.into())
}

// ── `/admin/settings/{name}` — GenericSettingHandler ─────────────────────────

#[derive(Clone, Copy)]
enum NamedKind {
    /// GET/POST set|reset (`GenericSettingHandler`).
    Value,
    /// GET status + POST enable|disable (admin-web `setToggle` on `registration_token_required`).
    DbToggleDefaultDisabled,
    /// Mail on the shared HTTPS port. Same wire shape as `DbToggleDefaultDisabled`,
    /// but the default is the config file's `alpn_*` directive rather than a
    /// constant, so the answer comes from the live flag.
    SharedPort(SharedProto),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SharedProto {
    Imap,
    Smtp,
}

struct NamedRoute {
    db_key: &'static str,
    kind: NamedKind,
}

fn named_routes() -> HashMap<&'static str, NamedRoute> {
    use settings_keys as k;
    let mut m = HashMap::new();
    let value = |db_key: &'static str| NamedRoute {
        db_key,
        kind: NamedKind::Value,
    };
    for (path, key) in [
        ("smtp_port", k::SMTP_PORT),
        ("submission_port", k::SUBMISSION_PORT),
        ("submission_tls_port", k::SUBMISSION_TLS_PORT),
        ("imap_port", k::IMAP_PORT),
        ("imap_tls_port", k::IMAP_TLS_PORT),
        ("turn_port", k::TURN_PORT),
        ("sasl_port", k::SASL_PORT),
        ("iroh_port", k::IROH_PORT),
        ("http_port", k::HTTP_PORT),
        ("https_port", k::HTTPS_PORT),
        ("http_proxy_port", k::HTTP_PROXY_PORT),
        ("smtp_local_only", k::SMTP_LOCAL_ONLY),
        ("submission_local_only", k::SUBMISSION_LOCAL_ONLY),
        ("submission_tls_local_only", k::SUBMISSION_TLS_LOCAL_ONLY),
        ("imap_local_only", k::IMAP_LOCAL_ONLY),
        ("imap_tls_local_only", k::IMAP_TLS_LOCAL_ONLY),
        ("turn_local_only", k::TURN_LOCAL_ONLY),
        ("iroh_local_only", k::IROH_LOCAL_ONLY),
        ("http_local_only", k::HTTP_LOCAL_ONLY),
        ("https_local_only", k::HTTPS_LOCAL_ONLY),
        ("smtp_hostname", k::SMTP_HOSTNAME),
        ("turn_realm", k::TURN_REALM),
        ("turn_secret", k::TURN_SECRET),
        ("turn_relay_ip", k::TURN_RELAY_IP),
        ("turn_relay_port_min", k::TURN_RELAY_PORT_MIN),
        ("turn_relay_port_max", k::TURN_RELAY_PORT_MAX),
        ("turn_ttl", k::TURN_TTL),
        ("iroh_relay_url", k::IROH_RELAY_URL),
        ("http_proxy_path", k::HTTP_PROXY_PATH),
        ("http_proxy_username", k::HTTP_PROXY_USERNAME),
        ("http_proxy_password", k::HTTP_PROXY_PASSWORD),
        ("admin_path", k::ADMIN_PATH),
        ("admin_web_path", k::ADMIN_WEB_PATH),
        ("dclogin_imap_security", k::DCLOGIN_IMAP_SECURITY),
        ("dclogin_smtp_security", k::DCLOGIN_SMTP_SECURITY),
        ("language", k::LANGUAGE),
        ("appendlimit", k::APPENDLIMIT),
        ("max_message_size", k::MAX_MESSAGE_SIZE),
        ("max_federation_size", k::MAX_FEDERATION_SIZE),
        ("message_retention", k::MESSAGE_RETENTION),
        ("webmail_cors_origins", k::WEBMAIL_CORS_ORIGINS),
    ] {
        m.insert(path, value(key));
    }
    m.insert(
        "registration_token_required",
        NamedRoute {
            db_key: k::REGISTRATION_TOKEN_REQUIRED,
            kind: NamedKind::DbToggleDefaultDisabled,
        },
    );
    m.insert(
        "allow_inbound_remote_rcpt",
        NamedRoute {
            db_key: k::ALLOW_INBOUND_REMOTE_RCPT,
            kind: NamedKind::DbToggleDefaultDisabled,
        },
    );
    m.insert(
        "shared_port_imap",
        NamedRoute {
            db_key: k::SHARED_PORT_IMAP,
            kind: NamedKind::SharedPort(SharedProto::Imap),
        },
    );
    m.insert(
        "shared_port_smtp",
        NamedRoute {
            db_key: k::SHARED_PORT_SMTP,
            kind: NamedKind::SharedPort(SharedProto::Smtp),
        },
    );
    m
}

/// `POST /admin/settings/language`, etc. (not `/admin/settings` or `/admin/settings/federation`).
pub async fn named_setting(
    st: &AdminState,
    method: &str,
    resource: &str,
    body: &Value,
) -> AdminResult {
    const PREFIX: &str = "/admin/settings/";
    let Some(name) = resource.strip_prefix(PREFIX) else {
        return Err((404, format!("unknown resource: {resource}")));
    };
    if name.is_empty() || name.contains('/') {
        return Err((404, format!("unknown resource: {resource}")));
    }

    let routes = named_routes();
    let Some(route) = routes.get(name) else {
        return Err((404, format!("unknown resource: {resource}")));
    };

    match route.kind {
        NamedKind::Value => generic_setting(st, method, body, route.db_key).await,
        NamedKind::DbToggleDefaultDisabled => {
            db_toggle_setting(st, method, body, route.db_key, false).await
        }
        NamedKind::SharedPort(proto) => {
            shared_port_setting(st, method, body, route.db_key, proto).await
        }
    }
}

/// `/admin/settings/shared_port_imap` and `…_smtp` — serve mail on the HTTPS port.
///
/// The listener reads these flags once per connection and picks the matching TLS
/// config, so a change applies to the next connection without a restart. The one
/// case it cannot cover is a config file with no `chatmail tls://…` block: then
/// the HTTPS port is a plain listener and there is nothing to route, so the reply
/// says `restart_required` rather than pretending the switch did something.
async fn shared_port_setting(
    st: &AdminState,
    method: &str,
    body: &Value,
    db_key: &str,
    proto: SharedProto,
) -> AdminResult {
    let flags = &st.app.shared_port;
    let read = |p: SharedProto| match p {
        SharedProto::Imap => flags.imap(),
        SharedProto::Smtp => flags.smtp(),
    };
    let reply = |on: bool| {
        let mut out = json!({ "status": if on { "enabled" } else { "disabled" } });
        if !flags.demux_active() {
            out["restart_required"] = json!(true);
            out["detail"] = json!(
                "the HTTPS port is not multiplexing mail; add a `chatmail tls://…` \
                 block with alpn_imap / alpn_smtp and restart"
            );
        }
        Ok((200, Some(out)))
    };

    match method {
        "GET" => reply(read(proto)),
        "POST" => {
            let req: SettingActionBody =
                serde_json::from_value(body.clone()).map_err(|e| (400, e.to_string()))?;
            let on = match req.action.to_ascii_lowercase().as_str() {
                "enable" => true,
                "disable" => false,
                "set" => parse_bool_str(&body_value_as_string(&req.value)),
                _ => {
                    return Err((
                        400,
                        format!("invalid action: {} (expected enable|disable)", req.action),
                    ));
                }
            };
            set_setting(&st.pool, db_key, if on { "true" } else { "false" })
                .await
                .map_err(db_err)?;
            match proto {
                SharedProto::Imap => flags.set_imap(on),
                SharedProto::Smtp => flags.set_smtp(on),
            }
            reply(on)
        }
        _ => Err((405, format!("method {method} not allowed"))),
    }
}

#[derive(Deserialize)]
struct SettingActionBody {
    action: String,
    #[serde(default)]
    value: Value,
}

/// Madmail `GenericSettingHandler` — GET; POST `set` / `reset`.
pub(crate) async fn generic_setting(
    st: &AdminState,
    method: &str,
    body: &Value,
    db_key: &str,
) -> AdminResult {
    match method {
        "GET" => {
            let value = get_setting(&st.pool, db_key)
                .await
                .map_err(db_err)?
                .unwrap_or_default();
            let is_set = stored_setting_present(&st.pool, db_key).await?;
            Ok((200, Some(setting_response(db_key, &value, is_set, false))))
        }
        "POST" => {
            let req: SettingActionBody =
                serde_json::from_value(body.clone()).map_err(|e| (400, e.to_string()))?;
            match req.action.as_str() {
                "set" => {
                    let mut value = body_value_as_string(&req.value);
                    if value.is_empty() {
                        return Err((400, "value is required for action 'set'".into()));
                    }
                    if db_key == settings_keys::ADMIN_PATH
                        || db_key == settings_keys::ADMIN_WEB_PATH
                    {
                        value = chatmail_config::settings_policy::validate(
                            chatmail_config::settings_policy::setting_name(db_key),
                            &value,
                        )
                        .map_err(|e| (400, e.to_string()))?;
                        let other = effective_other_admin_path(st, db_key).await?;
                        if chatmail_config::settings_policy::admin_paths_overlap(&value, &other) {
                            return Err((400, "admin API and web paths must not overlap".into()));
                        }
                        if db_key == settings_keys::ADMIN_PATH
                            && chatmail_config::settings_policy::admin_path_uses_existing_post_route(
                                &value,
                            )
                        {
                            return Err((
                                400,
                                "admin API path conflicts with an existing POST route".into(),
                            ));
                        }
                    }
                    let mut enable_web = false;
                    if db_key == chatmail_db::settings_keys::ADMIN_WEB_PATH {
                        value = chatmail_admin_web::normalize_admin_web_path(&value)
                            .ok_or((400, "admin web path must not be empty".into()))?;
                        let needs_enable =
                            !get_bool_setting(&st.pool, settings_keys::ADMIN_WEB_ENABLED, false)
                                .await
                                .map_err(db_err)?;
                        st.pool
                            .check_settings_writable(if needs_enable {
                                &[
                                    settings_keys::ADMIN_WEB_PATH,
                                    settings_keys::ADMIN_WEB_ENABLED,
                                ]
                            } else {
                                &[settings_keys::ADMIN_WEB_PATH]
                            })
                            .map_err(db_err)?;
                        enable_web = needs_enable;
                    }
                    validate_setting_value(db_key, &value)?;
                    validate_turn_relay_port_setting(st, db_key, &value).await?;
                    set_setting(&st.pool, db_key, &value)
                        .await
                        .map_err(db_err)?;
                    if enable_web {
                        set_setting(&st.pool, settings_keys::ADMIN_WEB_ENABLED, "true")
                            .await
                            .map_err(db_err)?;
                    }
                    super::message_size::refresh_message_size_after_setting(st, db_key).await;
                    super::federation_size::refresh_federation_size_after_setting(st, db_key).await;
                    if db_key == chatmail_db::settings_keys::ADMIN_PATH {
                        let (applied, apply_error) =
                            match super::toggles::trigger_http_routes_reload(st).await {
                                Ok(()) => (true, None),
                                Err((_, msg)) => (false, Some(msg)),
                            };
                        return Ok((
                            200,
                            Some(admin_path_result(
                                &value,
                                true,
                                applied,
                                apply_error.as_deref(),
                            )),
                        ));
                    }
                    if db_key == chatmail_db::settings_keys::ADMIN_WEB_PATH {
                        super::toggles::trigger_http_routes_reload(st).await?;
                    }
                    Ok((200, Some(setting_response(db_key, &value, true, true))))
                }
                "reset" => {
                    if db_key == settings_keys::ADMIN_PATH
                        || db_key == settings_keys::ADMIN_WEB_PATH
                    {
                        st.pool.check_settings_writable(&[db_key]).map_err(db_err)?;
                        // After a reset the file directive (or built-in default) applies.
                        let (field, default) = if db_key == settings_keys::ADMIN_PATH {
                            (&st.file_config.admin_path, "/api/admin")
                        } else {
                            (&st.file_config.admin_web_path, "/admin")
                        };
                        let fallback = chatmail_config::settings_policy::validate(
                            chatmail_config::settings_policy::setting_name(db_key),
                            field.as_deref().unwrap_or(default),
                        )
                        .map_err(|e| (400, e.to_string()))?;
                        let other = effective_other_admin_path(st, db_key).await?;
                        if chatmail_config::settings_policy::admin_paths_overlap(&fallback, &other)
                        {
                            return Err((
                                400,
                                "reset would overlap the admin API and web paths".into(),
                            ));
                        }
                        if db_key == settings_keys::ADMIN_PATH
                            && chatmail_config::settings_policy::admin_path_uses_existing_post_route(
                                &fallback,
                            )
                        {
                            return Err((
                                400,
                                "admin API path conflicts with an existing POST route".into(),
                            ));
                        }
                    }
                    delete_setting(&st.pool, db_key).await.map_err(db_err)?;
                    super::message_size::refresh_message_size_after_setting(st, db_key).await;
                    super::federation_size::refresh_federation_size_after_setting(st, db_key).await;
                    if db_key == chatmail_db::settings_keys::ADMIN_PATH {
                        let effective = st
                            .file_config
                            .admin_path
                            .clone()
                            .unwrap_or_else(|| "/api/admin".into());
                        let effective =
                            chatmail_config::settings_policy::validate("admin_path", &effective)
                                .unwrap_or_else(|_| "/api/admin".into());
                        let (applied, apply_error) =
                            match super::toggles::trigger_http_routes_reload(st).await {
                                Ok(()) => (true, None),
                                Err((_, msg)) => (false, Some(msg)),
                            };
                        return Ok((
                            200,
                            Some(admin_path_result(
                                &effective,
                                false,
                                applied,
                                apply_error.as_deref(),
                            )),
                        ));
                    }
                    if db_key == chatmail_db::settings_keys::ADMIN_WEB_PATH {
                        super::toggles::trigger_http_routes_reload(st).await?;
                    }
                    Ok((200, Some(setting_response(db_key, "", false, true))))
                }
                _ => Err((
                    400,
                    format!("invalid action: {} (expected set|reset)", req.action),
                )),
            }
        }
        _ => Err((405, format!("method {method} not allowed"))),
    }
}

/// Enable/disable toggle stored as `true`/`false` (admin-web `setToggle`).
async fn db_toggle_setting(
    st: &AdminState,
    method: &str,
    body: &Value,
    db_key: &str,
    default_enabled: bool,
) -> AdminResult {
    match method {
        "GET" => {
            let on = get_bool_setting(&st.pool, db_key, default_enabled)
                .await
                .map_err(db_err)?;
            let status = if on { "enabled" } else { "disabled" };
            Ok((200, Some(json!({ "status": status }))))
        }
        "POST" => {
            let req: SettingActionBody =
                serde_json::from_value(body.clone()).map_err(|e| (400, e.to_string()))?;
            let on = match req.action.to_ascii_lowercase().as_str() {
                "enable" => true,
                "disable" => false,
                "set" => {
                    let v = body_value_as_string(&req.value);
                    parse_bool_str(&v)
                }
                _ => {
                    return Err((
                        400,
                        format!("invalid action: {} (expected enable|disable)", req.action),
                    ));
                }
            };
            set_setting(&st.pool, db_key, if on { "true" } else { "false" })
                .await
                .map_err(db_err)?;
            // Live flag for inbound remote RCPT — no full soft-reload required.
            if db_key == settings_keys::ALLOW_INBOUND_REMOTE_RCPT {
                st.app.inbound_remote_rcpt.set(on);
            }
            let status = if on { "enabled" } else { "disabled" };
            Ok((200, Some(json!({ "status": status }))))
        }
        _ => Err((405, format!("method {method} not allowed"))),
    }
}

fn setting_response(key: &str, value: &str, is_set: bool, restart_required: bool) -> Value {
    json!({
        "key": key,
        "value": value,
        "is_set": is_set,
        "restart_required": restart_required
    })
}

fn admin_path_result(value: &str, is_set: bool, applied: bool, apply_error: Option<&str>) -> Value {
    json!({
        "key": settings_keys::ADMIN_PATH,
        "value": value,
        "is_set": is_set,
        "applied": applied,
        "restart_required": !applied,
        "apply_error": apply_error,
    })
}

fn body_value_as_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        _ => value.to_string(),
    }
}

fn validate_setting_value(key: &str, value: &str) -> Result<(), (u16, String)> {
    if value.contains('\0') || value.contains('\n') || value.contains('\r') {
        return Err((400, "value contains invalid characters".into()));
    }

    if is_port_key(key) || is_turn_relay_port_key(key) {
        let port: u16 = value
            .parse()
            .map_err(|_| (400, "invalid port number: must be 1-65535".into()))?;
        if port == 0 {
            return Err((400, "invalid port number: must be 1-65535".into()));
        }
        return Ok(());
    }

    if key == settings_keys::TURN_TTL {
        let ttl: i64 = value
            .parse()
            .map_err(|_| (400, "invalid TTL: must be a positive integer".into()))?;
        if ttl < 1 {
            return Err((400, "invalid TTL: must be a positive integer".into()));
        }
        return Ok(());
    }

    if key == settings_keys::DCLOGIN_IMAP_SECURITY || key == settings_keys::DCLOGIN_SMTP_SECURITY {
        match value {
            "starttls" | "ssl" | "default" => return Ok(()),
            _ => {
                return Err((
                    400,
                    "invalid dclogin security mode: expected starttls|ssl|default".into(),
                ));
            }
        }
    }

    if key == settings_keys::APPENDLIMIT || key == settings_keys::MAX_MESSAGE_SIZE {
        return super::message_size::validate_message_size_value(value);
    }

    if key == settings_keys::MAX_FEDERATION_SIZE {
        return super::federation_size::validate_federation_size_value(value);
    }

    if key == settings_keys::MESSAGE_RETENTION {
        if parse_duration(value).is_err() {
            return Err((
                400,
                "invalid retention: use Go-style duration (e.g. 30d, 720h, 24h)".into(),
            ));
        }
        return Ok(());
    }

    if key == settings_keys::WEBMAIL_CORS_ORIGINS {
        if value.len() > 4096 {
            return Err((400, "cors origins list too long (max 4096)".into()));
        }
        if value == "*" {
            return Ok(());
        }
        for origin in value
            .split(&[',', '\n', '\r'][..])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !origin.starts_with("http://") && !origin.starts_with("https://") {
                return Err((
                    400,
                    format!("invalid origin {origin}: must start with http:// or https://"),
                ));
            }
        }
        return Ok(());
    }

    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || ".:/@-_".contains(c))
    {
        return Err((400, "value contains disallowed characters".into()));
    }

    if value.len() > 253 {
        return Err((400, "value too long (max 253 characters)".into()));
    }

    Ok(())
}

fn is_turn_relay_port_key(key: &str) -> bool {
    matches!(
        key,
        settings_keys::TURN_RELAY_PORT_MIN | settings_keys::TURN_RELAY_PORT_MAX
    )
}

async fn validate_turn_relay_port_setting(
    st: &AdminState,
    db_key: &str,
    value: &str,
) -> Result<(), (u16, String)> {
    if !is_turn_relay_port_key(db_key) {
        return Ok(());
    }
    let new_port: u16 = value
        .parse()
        .map_err(|_| (400, "invalid port number: must be 1-65535".into()))?;
    let (min, max) = turn_relay_bounds_for_validation(st, db_key, new_port).await?;
    let range = TurnRelayPortRange::resolve(min, max);
    let control = effective_turn_control_port(&st.pool, &st.file_config)
        .await
        .map_err(db_err)?;
    range.validate(control).map_err(|e| (400, e))
}

async fn turn_relay_bounds_for_validation(
    st: &AdminState,
    db_key: &str,
    new_port: u16,
) -> Result<(u16, u16), (u16, String)> {
    let file = st.file_config.effective_turn_relay_port_range();
    let stored_min =
        setting_port_or_default(&st.pool, settings_keys::TURN_RELAY_PORT_MIN, file.min).await?;
    let stored_max =
        setting_port_or_default(&st.pool, settings_keys::TURN_RELAY_PORT_MAX, file.max).await?;
    Ok(if db_key == settings_keys::TURN_RELAY_PORT_MIN {
        (new_port, stored_max)
    } else {
        (stored_min, new_port)
    })
}

async fn setting_port_or_default(
    pool: &DbPool,
    key: &str,
    default: u16,
) -> Result<u16, (u16, String)> {
    if let Ok(Some(v)) = get_setting(pool, key).await {
        if let Ok(p) = v.trim().parse::<u16>() {
            if p != 0 {
                return Ok(p);
            }
        }
    }
    Ok(default)
}

async fn effective_turn_control_port(
    pool: &DbPool,
    file_config: &AppConfig,
) -> Result<u16, String> {
    if let Ok(Some(v)) = get_setting(pool, settings_keys::TURN_PORT).await {
        if let Ok(p) = v.trim().parse::<u16>() {
            if p != 0 {
                return Ok(p);
            }
        }
    }
    Ok(if file_config.turn_port == 0 {
        3478
    } else {
        file_config.turn_port
    })
}

fn is_port_key(key: &str) -> bool {
    matches!(
        key,
        settings_keys::SMTP_PORT
            | settings_keys::SUBMISSION_PORT
            | settings_keys::SUBMISSION_TLS_PORT
            | settings_keys::IMAP_PORT
            | settings_keys::IMAP_TLS_PORT
            | settings_keys::TURN_PORT
            | settings_keys::SASL_PORT
            | settings_keys::IROH_PORT
            | settings_keys::SS_PORT
            | settings_keys::HTTP_PORT
            | settings_keys::HTTPS_PORT
            | settings_keys::SS_WS_PORT
            | settings_keys::SS_GRPC_PORT
            | settings_keys::HTTP_PROXY_PORT
    )
}
