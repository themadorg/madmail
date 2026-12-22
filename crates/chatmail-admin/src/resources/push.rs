// Copyright (C) 2026 themadorg
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::Deserialize;
use serde_json::{json, Value};

use chatmail_push::{
    consecutive_failures, push_mode, push_runtime_enabled, push_stats_snapshot, set_push_mode,
    PushMode, AUTO_DISABLE_AFTER_FAILURES,
};

use super::status_storage::db_err;
use crate::AdminState;

#[derive(Deserialize)]
struct ActionBody {
    action: String,
}

pub async fn service(st: &AdminState, method: &str, body: &Value) -> super::AdminResult {
    match method {
        "GET" => {
            let mode = push_mode(&st.pool).await.map_err(db_err)?;
            let enabled = push_runtime_enabled(&st.pool).await.map_err(db_err)?;
            Ok((
                200,
                Some(json!({
                    "status": if enabled { "enabled" } else { "disabled" },
                    "mode": mode.as_str(),
                    "notify_url": chatmail_push::notify_url(&st.pool).await.map_err(db_err)?,
                    "successful_notifications": push_stats_snapshot(),
                    "consecutive_failures": consecutive_failures(),
                    "auto_disable_after": AUTO_DISABLE_AFTER_FAILURES,
                })),
            ))
        }
        "POST" => {
            let req: ActionBody = serde_json::from_value(body.clone())
                .map_err(|e| (400, format!("invalid body: {e}")))?;
            let mode = match req.action.to_ascii_lowercase().as_str() {
                "configure" => {
                    let raw = body
                        .get("notify_url")
                        .and_then(Value::as_str)
                        .ok_or((400, "notify_url is required".into()))?;
                    let url = if raw.is_empty() {
                        chatmail_push::DEFAULT_NOTIFY_URL.to_owned()
                    } else {
                        chatmail_push::validate_notify_url(raw).ok_or((
                            400,
                            "Use an HTTPS notifier URL without credentials, query or fragment"
                                .into(),
                        ))?
                    };
                    chatmail_db::set_setting(
                        &st.pool,
                        chatmail_db::settings_keys::PUSH_NOTIFY_URL,
                        &url,
                    )
                    .await
                    .map_err(db_err)?;
                    return Ok((200, Some(json!({"notify_url":url}))));
                }
                "enable" | "on" => PushMode::On,
                "disable" | "off" => PushMode::Off,
                "auto" => PushMode::Auto,
                _ => {
                    return Err((
                        400,
                        "action must be enable, disable, auto, or configure".into(),
                    ));
                }
            };
            set_push_mode(&st.pool, mode).await.map_err(db_err)?;
            let enabled = mode.runtime_enabled();
            Ok((
                200,
                Some(json!({
                    "status": if enabled { "enabled" } else { "disabled" },
                    "mode": mode.as_str(),
                    "restart_required": true,
                })),
            ))
        }
        _ => Err((405, format!("method {method} not allowed"))),
    }
}

pub async fn unified(st: &AdminState, method: &str, body: &Value) -> super::AdminResult {
    let service = &st.app.unified_push;
    let data = match method {
        "GET" => service.snapshot(),
        "POST" if body.get("action").and_then(Value::as_str) == Some("test") => {
            let mailbox = body
                .get("mailbox")
                .and_then(Value::as_str)
                .ok_or((400, "Mailbox required".into()))?;
            let code = service
                .send(mailbox, true)
                .await
                .map_err(|_| (502, "Check mailbox, subscription and push service".into()))?;
            if !(200..300).contains(&code) {
                return Err((502, format!("Push service returned HTTP {code}")));
            }
            json!({"accepted":true,"status":code})
        }
        "POST" => {
            let change = serde_json::from_value(body.clone())
                .map_err(|_| (400, "Invalid UnifiedPush request".into()))?;
            service.update(change).await.map_err(|err| match err {
                chatmail_types::ChatmailError::Config(msg) => (400, msg),
                _ => (500, "Could not save UnifiedPush settings".into()),
            })?
        }
        _ => return Err((405, "Use GET or POST".into())),
    };
    Ok((200, Some(data)))
}
