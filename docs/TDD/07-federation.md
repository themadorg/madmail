# Federation & HTTP Delivery (`/mxdeliv`)

**Implementation:** inbound HTTP — `crates/chatmail-fed` (`mxdeliv`, `security`); outbound — `crates/chatmail-delivery`; stats — `chatmail-state::tracker` + `chatmail-db`.

**Operator CLI:** [`../guide/cli/federation.md`](../guide/cli/federation.md) · [`dkim.md`](../guide/cli/dkim.md) · [`endpoint-cache.md`](../guide/cli/endpoint-cache.md) · TDD [14-cli-tools.md](14-cli-tools.md).

## Overview
Chatmail uses **HTTP-based federation** as the primary delivery method between servers, with traditional SMTP as fallback. This enables reliable delivery even for IP-only deployments without DNS MX records.

Outbound transports are individually allow/block (`__FEDERATION_TRANSPORT_HTTPS__`, `__FEDERATION_TRANSPORT_HTTP__`, `__FEDERATION_TRANSPORT_SMTP__`). Missing keys stay allowed, so an untouched server still tries HTTPS `/mxdeliv`, then plain HTTP, then SMTP. `madmail federation transport` and `POST /admin/settings/federation` (`transports`) write the same keys. Blocking all three fails that delivery with `delivery blocked by outbound transport policy: https, http and smtp are all blocked (recipient domain <domain>)` and does not dial. A failure caused by the transport policy is **permanent**, like an MTA 5.7.x policy reject: the queue removes the entry and does not retry. That covers all three blocked and, when `smtp` is blocked so no SMTP fallback is left, an `http://` endpoint rewrite while `http` is blocked, a refused cleartext redirect (below), or any 4xx from `/mxdeliv`. With `smtp` allowed those cases still fall through to SMTP. Transient HTTP errors with `smtp` blocked stay temporary and are retried. The reason text names the blocked transport and the recipient domain. When `http` is blocked, a 3xx from an `https://` `/mxdeliv` to anything but `https://` is refused and counts as a policy block. Each failure with `smtp` blocked is counted in federation stats against the last `/mxdeliv` scheme tried or blocked (`failed_https` / `failed_http`), so an `http://` endpoint rewrite refused because `http` is blocked counts as `failed_http` although nothing was dialed; the all-blocked case dials nothing and is not counted. A local sender gets a delivery report with that reason (below).

`__FEDERATION_TRANSPORT_DOMAINS__` is a JSON object of destination-domain overrides (`{"evil.test":{"smtp":"block"}}`). A missing transport key inherits the global mode. Delivery uses the recipient domain. An override wins in both directions: `allow` re-enables a transport blocked globally, `block` disables one allowed globally (`TransportPolicy::apply`, used by delivery and by `transport status DOMAIN`). Corrupt JSON is ignored on load and the global modes apply. A write (`transport set --domain`, admin POST with `domain`) refuses a stored value that is not a JSON object instead of replacing it, so the operator must delete the setting first. The CLI returns a config error; the admin POST returns 400 and saves no other field of that body (`check_domain_overrides_writable` runs before any write). Entries inside a valid object that do not parse (bad domain key, non-object body, unknown mode) are dropped on the next write. Every domain shares this one row, so a write is a read-modify-write: in the server, `FederationTransportPolicy::update_domain` holds a `tokio::sync::Mutex` across load, change, save and cache reload (the webhooks `update_lock` pattern). The CLI writes the row from a separate process without that lock, so a CLI `set --domain` that runs at the same moment as an admin POST can still lose one of the two changes; check `transport status` after concurrent edits. The value lives in `settings`, so the existing sqlite-to-postgres copy carries it.

A permanent failure, an expiry, or a run of attempts that gives up writes one `mailer-daemon` `multipart/report` (`report-type=delivery-status`) into the local sender's inbox. The text part is the reason, at most 2000 bytes, as CRLF lines: a CRLF, a bare CR or a bare LF in the reason each end one line, a tab inside a line is kept (trailing whitespace on each line and at both ends of the reason is trimmed), other control characters are dropped, and a line over 998 bytes is split. The MIME boundary is random and is checked to occur nowhere in the values placed in the parts (the text, the reporting domain, the recipient, the status, the diagnostic and the original header block), so a reason line that starts with `--` cannot end a part. The third part carries the original header block (CRLF lines, at most 8 KiB, never the body), including `Message-ID`, so Delta Chat can mark that message failed. The report is not sent to a remote sender, and a report is not generated for `mailer-daemon` itself or for a local address that has no account or is blocked (`local_recipient_allowed_or_db`, the same check as inbound delivery), so a deleted account's maildir is not recreated. Over quota, the report is skipped and the `user.quota_exceeded` webhook fires with path `federation.dsn`. Each failed recipient gets its own report. The PGP gate already accepts this shape. Entries that are already expired when the queue is loaded at start-up are handed to the workers, so their reports are written in the background and do not delay the listeners. **Difference from v1:** the `bounce {}` block and `autogenerated_msg_domain` that `madmail install` writes into `madmail.conf` are accepted but ignored; reports always come from `mailer-daemon@<sender domain>`.

## Wire Protocol

### Sending (Outbound)
```
POST /mxdeliv HTTP/1.1
Host: recipient-server
X-Mail-From: sender@domain
X-Mail-To: recipient@domain
X-Mail-To: another@domain
Content-Type: application/octet-stream

<complete RFC 5322 message>
```

The RFC 5322 body is **DKIM-signed once per remote destination domain batch** (`rsa-sha256`, selector `default`, relaxed/relaxed, `d=` = From domain) immediately before POST / SMTP when `{state_dir}/dkim/default.private` exists (created on first outbound, at `madmail install`, or by `madmail dkim show` for DNS names). cmdeploy `filtermail` rejects unsigned mail (`554 5.7.1 No DKIM signature found`, HTTP 400 on `/mxdeliv`) and requires a signature that verifies against DNS with **strict From/`d=` alignment**. IP-literal From is left unsigned (filtermail treats that as a no-op). Run **`madmail dkim show`**, publish the printed TXT at `default._domainkey`, then **`madmail dkim check`**.

For large federated groups with more than 64 recipients on a single peer domain, `chatmail-delivery::transport` signs the message body once and dispatches wire chunks of at most **`MAX_RCPTS_PER_DOMAIN_BATCH` (= 64)** `X-Mail-To` headers concurrently over the pooled HTTP keep-alive client (and uses the same 64-recipient chunk ceiling on SMTP fallback). 64 stays safely below default HTTP/1.1 100-header caps (including reverse proxies/CDNs and unpatched peers) and RFC 5321's 100-recipient minimum. On partial chunk failure (`PartialTemporary` / `PartialPermanent`), only the failed recipients remain queued (or receive DSNs) so already-delivered chunks are never duplicated on retry.

*(Historically called “RFC 822”; use [RFC 5322](RFC/rfc5322.txt) — [datatracker](https://datatracker.ietf.org/doc/html/rfc5322).)*

### Receiving (Inbound)
Server must:
1. Accept up to **512 HTTP/1.1 headers** per connection (`HTTP1_MAX_HEADERS = 512` on both TLS and cleartext listeners) so Madmail v1 (Go `net/http`) peers sending 100+ `X-Mail-To` headers in a single POST are not rejected by hyper's default 100-header cap
2. Validate `X-Mail-From` and at least one `X-Mail-To`
3. Parse RFC 5322 body
4. Run federation policy check on sender domain
5. Run PGP enforcement
6. Enforce **`max_federation_size`** (default **70M**, separate from SMTP/IMAP `max_message_size`) — Axum `DefaultBodyLimit` on `/mxdeliv` matches the effective cap so large Delta Chat post-messages are not rejected at 2 MiB
7. Deliver to each recipient's mailbox via `DeliveryTarget`
8. Return `403 Forbidden` when federation policy rejects the sender (Madmail); do not accept and answer `200` for blocked mail

### Response Codes
| Code | Meaning |
|------|---------|
| 200  | Accepted for all valid recipients |
| 400  | Bad request (missing headers, unparseable body) |
| 403  | Federation policy rejected |
| 404  | No valid recipients |
| 413  | Message too large |
| 500  | Internal error |

## Outbound retry queue (`target.queue`)

Madmail persists failed remote deliveries under `target.queue remote_queue` and retries with exponential backoff. madmail-v2 mirrors most of this, with one deliberate difference:

| Setting (`maddy.conf`) | Default | Meaning |
|------------------------|---------|---------|
| `max_tries` | 3 | Attempts per recipient before the entry is removed and the local sender gets a delivery report |
| `max_parallelism` | 16 | Concurrent deliveries |
| `initial_retry` | 1m | First retry delay (Go duration: `1m`, `15m`, `1h`, …) |
| `retry_time_scale` | 1.25 | Backoff multiplier |
| `post_init_delay` | 10s | Startup grace before processing loaded entries |
| `max_delivery_time` / `delivery_timeout` | **10m** | **madmail-v2 only:** max wall-clock time in queue; older messages are logged as failed and removed, and the local sender gets a delivery report (Madmail has no equivalent cap and may retry for days) |
| `location` | `{state_dir}/remote_queue` | On-disk queue directory |

Each queued remote domain batch writes **one** entry per destination domain: `{id}.meta` (JSON with `rcpt_to` + optional `rcpt_tos` array for backward compatibility with legacy single-recipient `.meta` files, plus `queued_at_unix`) and `{id}.body` (RFC 5322 bytes written once and hard-linked across distinct destination domains). Durability follows `MailboxStore`'s `FsyncMode` via `FsyncCoordinator::commit_files_and_directory` (`Always` syncs inline; `Optimized` coalesces file/directory syncs; `Never` skips fsync). Remote SMTP/IMAP accept enqueues immediately; the worker delivers via HTTPS/HTTP `/mxdeliv` (chunking >64 recipients per domain concurrently). Temporary failures requeue (shrinking `rcpt_tos` to failed chunks on partial failure) until `max_tries` or `max_delivery_time`. An HTTP 4xx from `/mxdeliv` ends the HTTP step only: with `smtp` allowed, SMTP is tried next, and an SMTP failure is temporary; with `smtp` blocked, the 4xx is a permanent failure. When an entry fails permanently, reaches `max_tries`, or passes `max_delivery_time`, it is removed and a local sender gets a delivery report per failed recipient (see above).

**Delivery reports:** local senders get one (see above); remote senders get none. **Not yet:** full MX lookup for SMTP (madmail-v2 uses direct `:25` to resolved host).

## Delivery Priority (target.remote)
1. **HTTPS** `POST https://domain/mxdeliv` (InsecureSkipVerify for self-signed)
2. **HTTP**  `POST http://domain/mxdeliv` (fallback)
3. **SMTP**  Direct delivery to recipient host port 25 (last resort after HTTP failures)

Port 25 is the only SMTP port tried. MX records name a host, not a port, so inbound
mail cannot live anywhere else, and the relay-to-relay alternative is `/mxdeliv`
above. An implicit-TLS retry on `:443` existed until it was removed: relays demux
`:443` to a submission service requiring SASL auth, so it could never deliver, and
against a peer serving plain HTTPS there it blocked for the full 30s connect timeout
on every federation failure (`p7_ut07_no_implicit_tls_retry_on_443`).

## Endpoint Override System
Database table `dns_overrides` + short-lived in-memory TTL cache (`EndpointOverrideCache`, 2-second TTL in `chatmail-state`, avoiding repeated SQLite queries during multi-domain bursts while reflecting CLI/admin edits promptly).

Used to:
- Route traffic through exchangers (`madexchanger`)
- Redirect during migrations
- Override IP literals

CLI: [`madmail endpoint-cache set`](../guide/cli/endpoint-cache-set.md) (alias `dns-cache`); federation policy: [`madmail federation`](../guide/cli/federation.md) including `dismiss` / `undismiss` for silent-dismiss cache (`chatmail-state::silent_dismiss`)

### TARGET_HOST parsing (`chatmail-delivery::transport`)

- Full URL (`http://…` / `https://…`) → `FederationTarget::MxdelivUrl` (optional path; defaults to `/mxdeliv`).
- Hostname / bare IPv4 / `ipv4:port` → `FederationTarget::Host` → `https://{host}/mxdeliv` then HTTP.
- **IPv4 with port** must stay as `a.b.c.d:port` (not wrapped as `[a.b.c.d:port]`). See [problems/federation-ip-normalize-and-endpoint-port.md](../problems/federation-ip-normalize-and-endpoint-port.md).

### Inbound address normalize (`chatmail-fed::mxdeliv`)

Envelope `X-Mail-From` / `X-Mail-To` are normalized (case-fold localpart + `wrap_ip_domain`) before policy, account lookup, and maildir delivery so `user@1.2.3.4` matches registered `user@[1.2.3.4]`.

## FederationTracker (In-Memory)
Critical for diagnostics:
- Per-domain queue depth
- Success/failure counts per transport (HTTP/HTTPS/SMTP)
- Mean latency
- Last active timestamp

Flushed to DB every 30s. Exposed via `/admin/federation/servers`

## Failure reasons (`federation_failures`)

When the outbound queue drops an entry, it adds one per failed recipient to an hourly counter keyed by recipient domain and reason code (`chatmail-delivery::failure_stats`). This is the point where a local sender gets a delivery report. The write goes straight to the DB; a write error is logged and does not affect delivery.

| Reason | Source |
|--------|--------|
| `federation_policy` | Domain policy refused an entry that was already queued |
| `transport_policy` | The outbound transport policy left no usable path. This includes a 4xx from `/mxdeliv` that is not a refusal while `smtp` is blocked, such as 404 from a peer without `/mxdeliv`: its SMTP server was not tried |
| `remote_rejected` | The peer refused the message permanently on the last attempt: a 5xx SMTP reply, or a 4xx from `/mxdeliv` when SMTP is blocked or gives no reply. A 4xx SMTP reply is a delay, whatever `/mxdeliv` answered. The `/mxdeliv` codes 404, 405, 408, 425 and 429 are not refusals |
| `bad_address` | Recipient address has no domain (`user@`); not retried, counted under `(none)` |
| `gave_up` | `max_tries` reached, and the last attempt was not a refusal |
| `expired` | `max_delivery_time` passed, and the last attempt was not a refusal |

While SMTP is allowed, a refusal is still retried until `max_tries` or `max_delivery_time`. `last_refused` in the queue entry's `.meta` file records whether the last attempt was refused, so the count survives a restart.

Only the domain, code, hour, and count are stored, so the table stays within No-Log ([12-security.md](12-security.md)). Rows older than 30 days are deleted hourly. A recipient refused by the domain policy at submission never enters the queue and is not counted. Exposed via `/admin/federation/failures` and `madmail federation failures`. **Difference from v1:** v1 has no equivalent.

## Implementation modules (`crates/`)

| Madmail path | madmail-v2 crate | Notes |
|--------------|-------------------|-------|
| `internal/target/remote/` | `chatmail-delivery` | `queue`, `router`, `transport`, `federation_http` — shared `reqwest` client for `/mxdeliv` POSTs |
| `internal/target/queue/queue.go` | `chatmail-config::queue` | `target.queue` settings parsed into `AppConfig.queue` |
| `internal/endpoint/chatmail/` (`/mxdeliv`) | `chatmail-fed` | `mxdeliv.rs`, `security.rs`; `server.rs` (`DefaultBodyLimit` from `FederationSizeLimit`) |
| Federation HTTP body cap | `chatmail-state::federation_size` | Default **70M**; DB `__MAX_FEDERATION_SIZE__`; config `max_federation_size` |
| `internal/federationtracker/` | `chatmail-state::tracker` | Flushed via `chatmail-state::flusher` → `chatmail-db` |
| `internal/endpoint_cache/` | `chatmail-db::endpoint_cache` | Overrides read on outbound routing |
| Federation policy / silent dismiss | `chatmail-state::policy`, `silent_dismiss` | Hydrated from `chatmail-db::federation_policy` |
| PGP on receive | `chatmail-pgp` | Called from `mxdeliv` and SMTP ingest paths |

## Implementation references

Index: [`CONTEXT.md`](CONTEXT.md).

| Concern | madmail | cmrelay | cmdeploy | stalwart |
|---------|---------|---------|----------|----------|
| `/mxdeliv` receive | [`chatmail.go`](../../context/madmail/internal/endpoint/chatmail/chatmail.go) (`handleReceiveEmail`), [`mxdeliv_security.go`](../../context/madmail/internal/endpoint/chatmail/mxdeliv_security.go) | [`mxdeliv.rs`](../../context/cmrelay/src/filtermail/src/mxdeliv.rs) | — | — |
| Outbound HTTP/SMTP | [`target/remote/remote.go`](../../context/madmail/internal/target/remote/remote.go), [`connect.go`](../../context/madmail/internal/target/remote/connect.go) | [`outbound.rs`](../../context/cmrelay/src/filtermail/src/outbound.rs), [`transport.rs`](../../context/cmrelay/src/filtermail/src/transport.rs) | Postfix routing | [`smtp/outbound/`](../../context/stalwart/crates/smtp/src/outbound/) |
| Federation policy | [`federationtracker/policy.go`](../../context/madmail/internal/federationtracker/policy.go), [`tracker.go`](../../context/madmail/internal/federationtracker/tracker.go) | — | — | — |
| DNS overrides | [`endpoint_cache/`](../../context/madmail/internal/endpoint_cache/) | — | — | — |
| Exchanger | [`exchangers/madexchanger/`](../../context/madmail/exchangers/madexchanger/) | — | — | — |
| Tests | [`test_07_federation.py`](../../context/madmail/tests/deltachat-test/scenarios/test_07_federation.py), [`test_22_mxdeliv_security.py`](../../context/madmail/tests/deltachat-test/scenarios/test_22_mxdeliv_security.py) | — | — | — |

## Security Notes
- TLS verification **disabled** for federation HTTP (self-signed certs are normal in Chatmail)
- Message authenticity comes from end-to-end **PGP** encryption
- Admin protection: never deliver to `admin@`, `postmaster@`, etc. via federation

## Related RFCs

Federation wire format and HTTP delivery. Index: [`RFC/README.md`](RFC/README.md).

| RFC | Topic | Local |
|-----|-------|-------|
| [5322](https://datatracker.ietf.org/doc/html/rfc5322) | Internet Message Format (`/mxdeliv` body) | [rfc5322.txt](RFC/rfc5322.txt) |
| [5321](https://datatracker.ietf.org/doc/html/rfc5321) | SMTP fallback delivery | [rfc5321.txt](RFC/rfc5321.txt) |
| [9110](https://datatracker.ietf.org/doc/html/rfc9110) | HTTP semantics (`POST /mxdeliv`) | [rfc9110.txt](RFC/rfc9110.txt) |

Regenerate offline copies: [`RFC/download-rfcs.sh`](RFC/download-rfcs.sh).

## Testing

### Unit tests (`cargo test`)

| ID | Crate | Scope |
|----|-------|--------|
| `p7_ut04_federation_router_accepts_body_above_axum_default` | `chatmail-fed` | 3 MiB POST passes HTTP layer when limit is 4M (not Axum 2 MiB default) |
| `p7_ut05_federation_router_rejects_body_over_limit` | `chatmail-fed` | 5 MiB POST → HTTP 413 when limit is 4M |
| `p7_ut06_rejects_body_over_federation_size` | `chatmail-fed` | `handle_mxdeliv` enforces `check_federation_size` → 413 |
| `federation_size_*` | `chatmail-state` | DB seed 70M, set/reset |
| `effective_max_federation_bytes_*` | `chatmail-config` | Defaults, maddy.conf parse, DB resolve |
| `admin_federation_size_*` | `chatmail-admin` | `/admin/federation-size`, settings federation snapshot |

### E2E

Must pass `test_07_federation.py` (Parts A–D), including port blocking scenarios (HTTPS only, HTTP only, SMTP only).

**Big-file roundtrip:** `test_23_bigfile_roundtrip.py` — 5 MiB SHA-256 cross-relay via pre/post split; requires federation body limit ≥ post-message size (~7–8 MiB encrypted). Regression: outbound queue log `413 Payload Too Large` on `/mxdeliv`.