# Data models (Madmail-compatible SQL)

madmail-v2 uses **one consolidated database** (`state_dir/chatmail.db` for SQLite, or Postgres DSN from `maddy.conf`) containing the Madmail **imapsql** extension tables. Madmail splits `credentials.db` (auth KV) and `imapsql.db` (everything else); madmail-v2 can still read Madmail `passwords` tables that use `key`/`value` columns.

**Backends:** SQLite (default) and **Postgres** (`DbPool::Postgres`, `migrations/postgres/`). Postgres supports Madmail schema import plus extension migrations. Copy SQLite application tables with [`madmail db sqlite-to-postgres`](../guide/cli/db-sqlite-to-postgres.md). Operator how-to: [user-guide/18-postgres.md](../project/user-guide/18-postgres.md).

Schema source of truth in code: `crates/chatmail-db/migrations/` (SQLite + Postgres variants), and `crates/chatmail-db/src/startup_tables.rs` for tables created at startup without a migration ([04-storage-layer.md](04-storage-layer.md#tables-created-at-startup)).

Madmail GORM models: [`context/madmail/internal/db/models.go`](../../context/madmail/internal/db/models.go).

## `settings`

| Column | Type | Notes |
|--------|------|-------|
| `key` | TEXT PK | `__REGISTRATION_OPEN__`, etc. |
| `value` | TEXT | `true` / `false` / policy string |

Compatible with Madmail `settings_table` / credentials DB KV.

**Full key catalogue** (names, defaults, admin paths, usage): [`13-configuration.md`](13-configuration.md#dynamic-settings-database). Source of truth in code: `chatmail-db::settings_keys`.

Sample keys:

| Key | CLI / admin | Notes |
|-----|-------------|-------|
| `__REGISTRATION_OPEN__` | [`registration`](../guide/cli/registration.md) | `/new` gate (default `true`, as seeded on install); with JIT, also the first-login IMAP/SMTP gate |
| `__MESSAGE_RETENTION_ENABLED__` | admin settings | Hourly maildir purge toggle |
| `__MESSAGE_RETENTION__` | admin settings | Duration (`30d`, `720h`, …) |
| `__APPENDLIMIT__` / `__MAX_MESSAGE_SIZE__` | [`message-size`](../guide/cli/message-size.md) | Effective cap (min of both) |
| `__MAX_FEDERATION_SIZE__` | `/admin/federation-size`, `/admin/settings/max_federation_size` | `/mxdeliv` HTTP body cap (default `70M`) |
| `__PUSH_MODE__` | [`push`](../guide/cli/push.md) | `auto` / `on` / `off` (default `off`) |
| `__WEBIMAP_ENABLED__` / `__WEBSMTP_ENABLED__` | [`webimap`](../guide/cli/webimap.md) | HTTP mail APIs |
| `__SMTP_PORT__`, … | [`port`](../guide/cli/port.md) | Listener overrides |

## `passwords` (dual schema)

**madmail-v2 native:**

| Column | Type |
|--------|------|
| `username` | TEXT PK |
| `hash` | TEXT (`bcrypt:…`, `argon2:…`) |
| `created_at` | INTEGER unix |

**Madmail `auth.pass_table` / `sql_table`:**

| Column | Type |
|--------|------|
| `key` | TEXT PK (username) |
| `value` | TEXT (password hash) |

Detected at runtime via `PRAGMA table_info(passwords)`.

## `quotas`

| Column | Type | Notes |
|--------|------|-------|
| `username` | TEXT PK | User or `__GLOBAL_DEFAULT__` |
| `max_storage` | BIGINT | Bytes |
| `created_at` | BIGINT | Unix |
| `first_login_at` | BIGINT | `1` = never logged in |
| `last_login_at` | BIGINT | |
| `used_token` | TEXT | Registration token consumed on first login |

Matches Madmail `db.Quota`.

## `blocked_users`

| Column | Type |
|--------|------|
| `username` | TEXT PK |
| `reason` | TEXT |
| `blocked_at` | TIMESTAMP |

## `registration_tokens`

| Column | Type |
|--------|------|
| `token` | TEXT PK |
| `max_uses` | INTEGER |
| `used_count` | INTEGER |
| `comment` | TEXT |
| `expires_at` | TIMESTAMP |
| `created_at` | TIMESTAMP |

## `dns_overrides` (endpoint overrides)

| Column | Type |
|--------|------|
| `lookup_key` | TEXT PK | Domain or IP |
| `target_host` | TEXT | Redirect target |
| `comment` | TEXT |
| `created_at`, `updated_at` | TIMESTAMP |

## `federation_rules`

Madmail shape (migrated in `20240401000000_madmail_compat.sql`):

| Column | Type |
|--------|------|
| `id` | INTEGER PK AUTOINCREMENT |
| `domain` | TEXT UNIQUE |
| `created_at` | INTEGER unix |

Policy mode is global (`__FEDERATION_POLICY__` = `ACCEPT` or `REJECT`); rows are blocklist (ACCEPT) or allowlist (REJECT).

## `federation_silent_dismiss`

Outbound federation domains whose mail is accepted but not delivered (Madmail `federation dismiss` parity).

| Column | Type |
|--------|------|
| `domain` | TEXT PK |
| `created_at` | INTEGER unix |

Managed via `/admin/federation/silent-dismiss` and CLI `madmail federation dismiss`. Cached in `chatmail-state::FederationSilentDismissCache`.

## `mailbox_modseq`

Durable per-user INBOX modseq / change-id (monotonic across restarts).

| Column | Type |
|--------|------|
| `username` | TEXT PK |
| `modseq` | INTEGER |

Seeds `chatmail-state::EventBus` at boot; flushed every 30s by `flusher`. Required for future CONDSTORE/QRESYNC-style delta sync.

## `federation_server_stats`

Per-domain counters flushed from `FederationTracker` every 30s. Columns match Madmail `FederationStat` snapshot fields.

## `federation_failures`

Final outbound federation failures, counted per recipient domain, reason code, and hour. Holds no addresses, message IDs, or error text (No-Log).

| Column | Type |
|--------|------|
| `domain` | TEXT |
| `reason` | TEXT (`federation_policy`, `transport_policy`, `remote_rejected`, `bad_address`, `gave_up`, `expired`) |
| `hour` | INTEGER unix, start of the hour |
| `count` | INTEGER |

Created at startup, not by a migration. Primary key: (`domain`, `reason`, `hour`). Written by the outbound queue; rows older than 30 days are deleted hourly by `flusher`. Read by `/admin/federation/failures` and `madmail federation failures`.

## `message_stats`

| Column | Type |
|--------|------|
| `name` | TEXT PK | `sent_messages`, `outbound_messages`, `received_messages`, `push_successful_notifications` |
| `count` | INTEGER | Flushed from in-memory atomics every 30s |

Runtime increments: SMTP DATA (`record_smtp_accepted`), `/mxdeliv` + WebSMTP (`record_inbound_delivery`), remote queue success (`increment_outbound`), push notify 2xx (`chatmail-push::stats`). See Madmail `msgcounter.go`.

## `bandwidth_site_daily` and `bandwidth_user_monthly`

Network payload bytes, added every 30s from `chatmail-state::BandwidthTracker`. Site rows are per UTC day, account rows per UTC month only. See [22-bandwidth-monitoring.md](22-bandwidth-monitoring.md).

| Column | Type |
|--------|------|
| `day` / `month` | TEXT, `YYYY-MM-DD` / `YYYY-MM` |
| `username` | TEXT (`bandwidth_user_monthly` only) |
| `category` | TEXT: `imap`, `smtp`, `federation`, `web`, `turn_relay` (site only) |
| `bytes_in`, `bytes_out` | INTEGER |

Created at startup, not by a migration. PK is every column except the byte counts. Site rows are kept 400 days, account rows for the current and previous month. Deleting an account deletes its rows.

## `exchangers`

Pull-based ingress relays (optional):

| Column | Type |
|--------|------|
| `name` | TEXT PK |
| `url` | TEXT |
| `enabled` | INTEGER |
| `poll_interval` | INTEGER |
| `last_poll_at` | TIMESTAMP |
| `created_at`, `updated_at` | TIMESTAMP |

## `push_tokens` (madmail-v2 extension)

| Column | Type |
|--------|------|
| `username` | TEXT |
| `device_token` | TEXT |
| `updated_at` | TIMESTAMP |

PK (`username`, `device_token`). Populated via IMAP `SETMETADATA /private/devicetoken` (`XDELTAPUSH`). Pruned after 90 days without refresh; stale tokens removed on HTTP 410 from `notifications.delta.chat`. See [23-push-notifications.md](23-push-notifications.md).

## Contact sharing (`sharing.db`)

Separate SQLite file (`{state_dir}/sharing.db`) — not in `chatmail.db`. Managed by `chatmail-db::sharing`.

| Column | Type |
|--------|------|
| `slug` | TEXT PK |
| `url` | TEXT |
| `name` | TEXT |
| `created_at` | TEXT |

CLI: `madmail sharing` (create/list/edit/reserve/remove). The public on/off switch is not a column here. It is `__CONTACT_SHARING_ENABLED__` in the main `settings` table, falling back to config `enable_contact_sharing` when that row is absent. Disabling public pages does not delete this file. Admin RPC: `GET`/`POST /admin/services/contact_sharing`. Per-link admin HTTP `/admin/shares` is not implemented.

## Not replicated (Madmail-only)

| Madmail | Reason |
|---------|--------|
| go-imap-sql `users` / `mboxes` / `msgs` | madmail-v2 uses Maildir blobs under `state_dir/mail/` |
| `table_entries` legacy GORM KV | Superseded by `settings` |

## Mail storage (filesystem)

Under `{state_dir}/`:

| Path | Purpose |
|------|---------|
| `mail/{user}/Maildir/{cur,new,tmp}/` | Per-user maildir (Madmail external store / Dovecot parity) |
| `mail/{user}/Maildir/chatmail-uidlist` | Persistent IMAP UID index (`chatmail-storage::uidlist`) |
| `mail/{user}/folders/…` | Additional IMAP mailboxes (e.g. `DeltaChat`) |
| `blobs/{hh}/{sha256}` | Content-addressed dedup store when `blob_dedup on` |
| `remote_queue/` | Outbound federation retry queue (`chatmail-delivery`) |
| `pending_notifications/` | Disk-backed push notify jobs (`chatmail-push`) |

Full module map: [`04-storage-layer.md`](04-storage-layer.md).

## Implementation references

| Area | Path |
|------|------|
| Migrations | `crates/chatmail-db/migrations/` |
| Tables created at startup | `crates/chatmail-db/src/startup_tables.rs` |
| Passwords dual-read | `crates/chatmail-db/src/passwords.rs` |
| Settings keys | `crates/chatmail-db/src/settings_keys.rs` |
| Message retention (DB) | `crates/chatmail-db/src/message_retention.rs` — `__MESSAGE_RETENTION_*__` |
| Port overrides | `crates/chatmail-db/src/mail_ports.rs` |
| Dormant accounts | `crates/chatmail-db/src/maintenance.rs` |
| Federation inbound checks | `crates/chatmail-db/src/inbound.rs` |
| Silent dismiss | `crates/chatmail-db` + `chatmail-state::silent_dismiss` |
| IMAP MODSEQ persistence | `crates/chatmail-db/src/modseq.rs` |
| Contact sharing | `crates/chatmail-db/src/sharing.rs` |
| Postgres pool | `crates/chatmail-db/src/pool.rs` |
| Quota / policy RAM | `crates/chatmail-state/` |
| CLI operators | [`../guide/cli/README.md`](../guide/cli/README.md) |

## Related RFCs

Database tables back protocol behaviour (quotas, federation, credentials), not on-wire encoding. Index: [`RFC/README.md`](RFC/README.md).

| RFC | Topic | Local file |
|-----|-------|------------|
| [5322](https://datatracker.ietf.org/doc/html/rfc5322) | Message headers referenced in indexes/stats | [rfc5322.txt](RFC/rfc5322.txt) |
| [3501](https://datatracker.ietf.org/doc/html/rfc3501) | IMAP QUOTA / mailbox semantics (`quotas` table) | [rfc3501.txt](RFC/rfc3501.txt) |
| [2087](https://datatracker.ietf.org/doc/html/rfc2087) | QUOTA extension (storage limits) | [rfc2087.txt](RFC/rfc2087.txt) |
| [5464](https://datatracker.ietf.org/doc/html/rfc5464) | `push_tokens` / METADATA-related keys | [rfc5464.txt](RFC/rfc5464.txt) |
