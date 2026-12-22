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

//! Runtime settings keys stored in the `settings` table (Madmail-compatible).
//!
//! See `context/madmail/internal/api/admin/resources/settings.go` and
//! `context/madmail/docs/chatmail/settings_db.md`.

// ── Toggle settings ──────────────────────────────────────────────────────────
pub const REGISTRATION_OPEN: &str = "__REGISTRATION_OPEN__";
pub const JIT_REGISTRATION_ENABLED: &str = "__JIT_REGISTRATION_ENABLED__";
pub const REGISTRATION_TOKEN_REQUIRED: &str = "__REGISTRATION_TOKEN_REQUIRED__";
pub const TURN_ENABLED: &str = "__TURN_ENABLED__";
pub const IROH_ENABLED: &str = "__IROH_ENABLED__";
pub const SS_ENABLED: &str = "__SS_ENABLED__";
pub const SS_WS_ENABLED: &str = "__SS_WS_ENABLED__";
pub const SS_GRPC_ENABLED: &str = "__SS_GRPC_ENABLED__";
/// Auto-delete seen IMAP messages when enabled (`/admin/services/auto_purge_seen`).
pub const AUTO_PURGE_SEEN: &str = "__AUTO_PURGE_SEEN__";
/// Hourly deletion of message files older than `__MESSAGE_RETENTION__`.
pub const MESSAGE_RETENTION_ENABLED: &str = "__MESSAGE_RETENTION_ENABLED__";
/// Go-style duration (e.g. `30d`, `720h`) for maildir file rotation.
pub const MESSAGE_RETENTION: &str = "__MESSAGE_RETENTION__";
pub const HTTP_PROXY_ENABLED: &str = "__HTTP_PROXY_ENABLED__";
pub const ADMIN_WEB_ENABLED: &str = "__ADMIN_WEB_ENABLED__";
pub const WEBIMAP_ENABLED: &str = "__WEBIMAP_ENABLED__";
pub const WEBSOCKET_BRIDGE_ENABLED: &str = "__WEBSOCKET_BRIDGE_ENABLED__";
/// Public `/share` pages and contact slug URLs. Unset falls back to
/// `enable_contact_sharing` in the config file.
pub const CONTACT_SHARING_ENABLED: &str = "__CONTACT_SHARING_ENABLED__";
pub const WEBSMTP_ENABLED: &str = "__WEBSMTP_ENABLED__";
/// Comma/newline-separated browser origins allowed for WebIMAP/WebSMTP CORS (e.g. `http://127.0.0.1:5173`).
pub const WEBMAIL_CORS_ORIGINS: &str = "__WEBMAIL_CORS_ORIGINS__";
/// Delta Chat push (`XDELTAPUSH` + `notifications.delta.chat`) — `/admin/services/push`.
pub const PUSH_ENABLED: &str = "__PUSH_ENABLED__";
/// Trusted HTTPS Chatmail notification proxy.
pub const PUSH_NOTIFY_URL: &str = "__PUSH_NOTIFY_URL__";
/// Push mode: `auto`, `on`, or `off` (default).
pub const PUSH_MODE: &str = "__PUSH_MODE__";
pub const FEDERATION_POLICY: &str = "__FEDERATION_POLICY__";
pub const FEDERATION_ENABLED: &str = "__FEDERATION_ENABLED__";
/// Outbound `/mxdeliv` over TLS. `allow` (default when unset) or `block`.
pub const FEDERATION_TRANSPORT_HTTPS: &str = "__FEDERATION_TRANSPORT_HTTPS__";
/// Outbound `/mxdeliv` over plain HTTP. `allow` (default when unset) or `block`.
pub const FEDERATION_TRANSPORT_HTTP: &str = "__FEDERATION_TRANSPORT_HTTP__";
/// Outbound SMTP fallback. `allow` (default when unset) or `block`.
pub const FEDERATION_TRANSPORT_SMTP: &str = "__FEDERATION_TRANSPORT_SMTP__";
/// JSON object of per-destination transport overrides. A missing transport
/// inherits the global `__FEDERATION_TRANSPORT_*__` mode. Empty deletes the key.
pub const FEDERATION_TRANSPORT_DOMAINS: &str = "__FEDERATION_TRANSPORT_DOMAINS__";
/// When `"true"`, unauthenticated inbound SMTP (port 25) accepts non-local RCPT
/// (open-relay-class). Default off — file `allow_inbound_remote_rcpt` is the fallback
/// when this key is unset.
pub const ALLOW_INBOUND_REMOTE_RCPT: &str = "__ALLOW_INBOUND_REMOTE_RCPT__";
/// When set, overrides the `alpn_imap` directive: serve IMAP on the HTTPS port.
/// Unset falls back to the config file, so an untouched server behaves as before.
pub const SHARED_PORT_IMAP: &str = "__SHARED_PORT_IMAP__";
/// Same for `alpn_smtp` — submission on the HTTPS port.
pub const SHARED_PORT_SMTP: &str = "__SHARED_PORT_SMTP__";

// ── Port settings ────────────────────────────────────────────────────────────
pub const SMTP_PORT: &str = "__SMTP_PORT__";
pub const SUBMISSION_PORT: &str = "__SUBMISSION_PORT__";
pub const SUBMISSION_TLS_PORT: &str = "__SUBMISSION_TLS_PORT__";
pub const IMAP_PORT: &str = "__IMAP_PORT__";
pub const IMAP_TLS_PORT: &str = "__IMAP_TLS_PORT__";
pub const TURN_PORT: &str = "__TURN_PORT__";
pub const SASL_PORT: &str = "__SASL_PORT__";
pub const IROH_PORT: &str = "__IROH_PORT__";
pub const SS_PORT: &str = "__SS_PORT__";
pub const SS_WS_PORT: &str = "__SS_WS_PORT__";
pub const SS_GRPC_PORT: &str = "__SS_GRPC_PORT__";
pub const HTTP_PORT: &str = "__HTTP_PORT__";
pub const HTTPS_PORT: &str = "__HTTPS_PORT__";
/// When `"false"`, plain HTTP listener is not started (default: enabled).
pub const HTTP_ENABLED: &str = "__HTTP_ENABLED__";
/// When `"false"`, HTTPS listener is not started (default: enabled).
pub const HTTPS_ENABLED: &str = "__HTTPS_ENABLED__";
pub const HTTP_PROXY_PORT: &str = "__HTTP_PROXY_PORT__";

// ── Per-port access (local only when "true") ─────────────────────────────────
pub const SMTP_LOCAL_ONLY: &str = "__SMTP_LOCAL_ONLY__";
pub const SUBMISSION_LOCAL_ONLY: &str = "__SUBMISSION_LOCAL_ONLY__";
pub const SUBMISSION_TLS_LOCAL_ONLY: &str = "__SUBMISSION_TLS_LOCAL_ONLY__";
pub const IMAP_LOCAL_ONLY: &str = "__IMAP_LOCAL_ONLY__";
pub const IMAP_TLS_LOCAL_ONLY: &str = "__IMAP_TLS_LOCAL_ONLY__";
pub const TURN_LOCAL_ONLY: &str = "__TURN_LOCAL_ONLY__";
pub const SASL_LOCAL_ONLY: &str = "__SASL_LOCAL_ONLY__";
pub const IROH_LOCAL_ONLY: &str = "__IROH_LOCAL_ONLY__";
pub const HTTP_LOCAL_ONLY: &str = "__HTTP_LOCAL_ONLY__";
pub const HTTPS_LOCAL_ONLY: &str = "__HTTPS_LOCAL_ONLY__";

/// Operator-only JSON webhook settings, including the signing secret.
/// Read/write only through `/admin/services/webhooks`; never expose as generic settings.
pub const OPERATOR_WEBHOOKS: &str = "__OPERATOR_WEBHOOKS__";

// ── Configuration settings ───────────────────────────────────────────────────
pub const SMTP_HOSTNAME: &str = "__SMTP_HOSTNAME__";
pub const TURN_REALM: &str = "__TURN_REALM__";
pub const TURN_SECRET: &str = "__TURN_SECRET__";
pub const TURN_RELAY_IP: &str = "__TURN_RELAY_IP__";
pub const TURN_RELAY_PORT_MIN: &str = "__TURN_RELAY_PORT_MIN__";
pub const TURN_RELAY_PORT_MAX: &str = "__TURN_RELAY_PORT_MAX__";
pub const TURN_TTL: &str = "__TURN_TTL__";
pub const IROH_RELAY_URL: &str = "__IROH_RELAY_URL__";
pub const SS_CIPHER: &str = "__SS_CIPHER__";
pub const SS_PASSWORD: &str = "__SS_PASSWORD__";
pub const HTTP_PROXY_PATH: &str = "__HTTP_PROXY_PATH__";
pub const HTTP_PROXY_USERNAME: &str = "__HTTP_PROXY_USERNAME__";
pub const HTTP_PROXY_PASSWORD: &str = "__HTTP_PROXY_PASSWORD__";
pub const ADMIN_PATH: &str = "__ADMIN_PATH__";
pub const ADMIN_WEB_PATH: &str = "__ADMIN_WEB_PATH__";
pub const DCLOGIN_IMAP_SECURITY: &str = "__DCLOGIN_IMAP_SECURITY__";
pub const DCLOGIN_SMTP_SECURITY: &str = "__DCLOGIN_SMTP_SECURITY__";
pub const LANGUAGE: &str = "__LANGUAGE__";
/// `storage.imapsql` `appendlimit` override (e.g. `100M`).
pub const APPENDLIMIT: &str = "__APPENDLIMIT__";
/// `smtp` / `submission` `max_message_size` override (e.g. `100M`).
pub const MAX_MESSAGE_SIZE: &str = "__MAX_MESSAGE_SIZE__";
/// `/mxdeliv` federation HTTP body cap override (e.g. `70M`).
pub const MAX_FEDERATION_SIZE: &str = "__MAX_FEDERATION_SIZE__";

/// Pseudo-username row in `quotas` for server-wide default cap.
pub const GLOBAL_QUOTA_USERNAME: &str = "__GLOBAL_DEFAULT__";
