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
