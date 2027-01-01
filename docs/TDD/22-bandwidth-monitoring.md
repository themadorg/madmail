# Bandwidth monitoring and management

This document specifies how **madmail-v2** measures, stores, exposes, and optionally limits **network bandwidth** for the whole installation and per user. The goal is to help operators control VPS costs and detect abuse (heavy file sync, TURN voice/video calls, federation traffic).

**Related:**

- [09-admin-api.md](09-admin-api.md) — admin RPC envelope and resource catalogue
- [11-proxy-services.md](11-proxy-services.md) — TURN/STUN relay (likely largest bandwidth consumer)
- [20-deltachat-calls.md](20-deltachat-calls.md) — Delta Chat calls and TURN discovery
- [17-data-models.md](17-data-models.md) — existing `message_stats`, `quotas`, `federation_server_stats`
- [04-storage-layer.md](04-storage-layer.md) — maildir storage (disk quota, not network)

**Status:** Phases 1 and 3 are implemented: mail, federation and TURN bytes are counted, stored
and served by `/admin/bandwidth`, and mail per account by `/admin/bandwidth/users`. The admin
web page, TURN bytes per account, Iroh bytes, the NIC total, alerts and per-user limits are still planned.

---

## Problem statement

VPS providers bill on **egress bandwidth** (often with monthly caps, e.g. 100 GB). A chatmail installation with no other services can still exceed that limit when users:

- repeatedly download large attachments via IMAP FETCH;
- upload large messages via IMAP APPEND or SMTP submission;
- exchange federated mail over HTTP `/mxdeliv`;
- use **TURN relay** for voice/video calls (UDP media on relay ports);
- use **Iroh relay** for WebXDC realtime.

Before phase 1, madmail-v2 tracked **message counts** (`message_stats`), **disk usage** (`QuotaCache` / maildir scan), and **federation delivery counters** (`FederationTracker`), but **not network bytes**. The admin `/admin/status` endpoint reports IMAP connection counts and TURN relay **session count** (via `ss`), not bytes transferred.

**Success criteria:**

1. Operator sees **month-to-date egress** for the whole installation, broken down by category (mail, TURN, iroh, federation).
2. Operator sees **per-user breakdown** for mail paths; TURN per-user in a later phase.
3. Admin Web UI shows **time-series graphs** (daily / hourly) and top consumers.
4. Optional: **alerts and caps** when usage approaches provider limits or per-user policy.

---

## What consumes bandwidth (and what is measured today)

| Traffic source | Typical volume | Per-user attribution | Bytes counted |
|----------------|------------------|----------------------|-------------------|
| **IMAP FETCH** (download mail/attachments) | High for heavy file users | Yes (authenticated user) | Yes |
| **IMAP APPEND** (upload mail/attachments) | High | Yes | Yes |
| **SMTP inbound** (remote servers → local) | Medium | Site only | Yes |
| **SMTP submission** (clients sending) | Medium | Yes (AUTH user) | Yes |
| **Federation HTTP** (`/mxdeliv`, outbound delivery) | Medium | Outbound: local sender. Inbound: site only | Yes |
| **TURN relay** (voice/video calls) | **Very high** | Hard (see [TURN attribution](#turn-and-iroh-attribution)) | Yes, site total |
| **Iroh relay** (WebXDC realtime) | Medium–high | Hard | Enabled/disabled only |
| **WebIMAP / WebSMTP** | Same as IMAP/SMTP | Yes | Yes (message bodies) |

### Storage quota ≠ bandwidth

`QuotaCache` tracks **maildir bytes on disk** (`used_bytes`). A 50 MB attachment downloaded 20 times uses ~1 GB of egress but only 50 MB of storage. Bandwidth limits are a separate concern from [storage quota](17-data-models.md#quotas).

### Double counting

The same logical message may traverse multiple protocols (SMTP accept → IMAP FETCH on another device; local send → federation HTTP POST). **Network-byte accounting is correct to count each transfer** for VPS billing, but UI labels must say **“network bytes”**, not “unique file bytes”.

---

## Design goals

Two views, one system:

1. **Installation total** — “How close am I to my VPS cap?” (matches provider billing).
2. **Per-user breakdown** — “Who is driving cost?” (abuse prevention, support, policy).

Additionally:

- **Payload-first counting** — message/application bytes on the hot path; optional NIC-level reconciliation later.
- **Same patterns as existing stats** — in-memory atomics, 30s DB flush, admin JSON API, SvelteKit admin-web graphs.
- **No secrets in admin responses** — aggregate bytes only.

---

## Architecture overview

```mermaid
flowchart TB
    subgraph hooks [Instrumentation hooks]
        SMTP[SMTP session]
        IMAP[IMAP session]
        FED[Federation mxdeliv + delivery]
        TURN[TURN webrtc server]
        IROH[Iroh relay]
        WWW[WebIMAP / WebSMTP]
    end

    subgraph runtime [Runtime layer — chatmail-state]
        BT[BandwidthTracker]
        BT --> RAM[(in-memory counts)]
    end

    subgraph persist [Persistence — chatmail-db]
        SITE[bandwidth_site_daily]
        USERS[bandwidth_user_monthly]
    end

    subgraph expose [Admin]
        API["/admin/bandwidth"]
        UI[Admin Web graphs]
    end

    hooks --> BT
    RAM -->|flush every 30s| SITE
    RAM -->|flush every 30s| USERS
    API --> SITE
    API --> USERS
    UI --> API
```

The Iroh hook is planned; the rest is implemented.

---

## Traffic categories

A category says what the traffic was for. Direction is separate, seen from the server:
**`bytes_out`** is what it sent (what providers usually bill), **`bytes_in`** what it received.

| Category | Counts | Status |
|----------|--------|--------|
| `imap` | Message bytes in `FETCH` responses out, `APPEND` messages in. Includes IMAP over the WebSocket bridge | Implemented |
| `smtp` | Messages submitted by local users | Implemented |
| `federation` | Mail between servers: `/mxdeliv` and SMTP, both directions | Implemented |
| `web` | Messages read over WebIMAP and sent over WebSMTP | Implemented |
| `turn_relay` | Calls relayed by the TURN server, site only. [Details](#phase-a--site-total-turn-bytes-implemented) | Implemented |
| `iroh_relay`, `nic_total` | See below | Planned |

Counting rules:

- **Message payload only,** except for `turn_relay`, which counts whole UDP payloads. TLS, TCP and HTTP overhead, other protocol commands, web pages and
  downloads are not counted, so totals are lower than the provider's figure.
- **Every transfer counts.** Downloading a message twice, or retrying a federation delivery,
  counts twice. An attempt that never got a connection counts nothing.
- **Partial downloads count** for what was sent before the client disconnected. Rejected
  messages count once fully received; a message refused for its size does not.
- **Inbound server-to-server mail counts for the site only.** It arrives once however many
  local recipients it has, and none of them caused it.
- **Outbound federation is charged to the sender** when that is an account here. Bounces count
  for the site only. With `allow_inbound_remote_rcpt` on, relayed mail can name a local account
  as sender, so do not base enforcement on this number for such a server.

Per-user numbers therefore never add up to more than the site total.

---

## Data model

Created at startup by `crates/chatmail-db/src/startup_tables.rs`, not by a migration, so an operator can
still go back to the previous release. Queries are in `crates/chatmail-db/src/bandwidth.rs`.

| Table | Key | Values | Kept |
|-------|-----|--------|------|
| `bandwidth_site_daily` | `day` (`YYYY-MM-DD`), `category` | `bytes_in`, `bytes_out` | 400 days |
| `bandwidth_user_monthly` | `month` (`YYYY-MM`), `username`, `category` | `bytes_in`, `bytes_out` | Current and previous month |

All periods are UTC calendar periods.

**Why not daily rows per user:** they would record on which days each account was active, which
the No-Log policy avoids. A month is enough to find who drives the cost. Deleting an account
deletes its rows.

---

## Runtime component: `BandwidthTracker`

`crates/chatmail-state/src/bandwidth.rs`, held by `AppState` as `bandwidth`.

- **Hot path:** `record_in` / `record_out` add to memory only. `SentBytes` adds up one `FETCH`
  and records on drop, so an aborted download is still counted.
- **Flush:** the state flusher writes the bytes counted since the last flush every 30 s, and on
  shutdown, in one transaction. A failed flush keeps them in memory for the next one. Nothing
  is loaded at boot. A crash loses at most the last 30 s. Flushes run one at a time, so an
  admin query never reads totals while an earlier flush is still being written.
- **Memory:** an account uses memory only between its traffic and the next flush. Names come
  only from authenticated or existing accounts, so remote peers cannot grow the map.
- **Pruning:** the flusher removes expired rows at start and once per UTC day.

---

## Instrumentation hook points

### Mail (implemented)

| Location | What is counted | User |
|----------|-----------------|------|
| `chatmail-imap` `session.rs`: `handle_fetch`, `handle_append` | Body, partial body or headers sent; uploaded literal | Authenticated user |
| `chatmail-smtp` `session.rs`: `ingest_payload` | `DATA` payload | AUTH user on submission, none on port 25 |
| `chatmail-fed` `mxdeliv.rs`: `mxdeliv_handler` | POST body | None |
| `chatmail-delivery` `transport.rs`: `deliver_remote` | Body of each HTTP POST or SMTP `DATA` | Local sender |
| `chatmail-www`: `build_detail`, `websmtp_deliver` | Message read, message sent | Authenticated user |

### TURN and Iroh attribution

TURN REST credentials use **expiry timestamp as username**, not email (`crates/chatmail-turn/src/credentials.rs`):

```text
username = (now_unix + ttl_secs).to_string()
password = base64(HMAC-SHA1(secret, username))
```

Clients and Delta Chat core depend on this format — **do not change the credential shape** for per-user tracking.

#### Phase A — site total TURN bytes (implemented)

`crates/chatmail-turn/src/meter.rs` wraps the sockets of the TURN server: the listening
socket and each relay socket. Every UDP payload received or sent is reported to a
`TurnMeter`, which `crates/chatmail/src/turn_boot.rs` connects to `BandwidthTracker` as
category `turn_relay`.

- A relayed packet is received once and sent once, so it adds its size to both directions.
- When both sides of a call use this relay, media also passes between two relay sockets on
  the same machine. That hop never reaches the network and is not counted. If the public
  address is not on a local interface (1:1 NAT), the hop does leave the machine and counts.
- TURN and STUN headers and control messages count, UDP and IP headers do not.
- Counting happens per packet, so a call shows up while it is running.

The `turn` crate's own `alloc_close_notify` metric is not used: it covers only the direction
from the client to its peer, and only when the allocation ends.

#### Phase B — per-user TURN bytes

When IMAP serves `GETMETADATA "" /shared/vendor/deltachat/turn` (`crates/chatmail-imap/src/session.rs`):

1. Record `(authenticated_user, turn_username_expiry, issued_at)` in a pending map.
2. On TURN `ALLOCATE` with matching username, bind allocation ID → user.
3. On allocation close, attribute bytes to that user.
4. TTL-evict stale mappings.

Same correlation pattern can apply to Iroh metadata (`/shared/vendor/deltachat/irohrelay`) when the relay library exposes byte counts.

### Site total reconciliation (optional)

Periodic read of `/sys/class/net/{iface}/statistics/{tx,rx}_bytes` (default interface configurable):

- Store as `category = nic_total`, `username = ''`.
- Compare sum of application categories vs NIC delta to detect blind spots (SSH, DNS, OS updates, uninstrumented paths).

---

## Admin API

Both resources flush first, so the answer is current. Parameters go in the request `body` of
the [admin envelope](09-admin-api.md).

| Resource | Method | Body |
|----------|--------|------|
| `/admin/bandwidth` | GET | `days` (1 to 400, default 30) |
| `/admin/bandwidth/users` | GET | `month` (`current` or `previous`), `limit` (1 to 500, default 50), `username` |

`GET /admin/bandwidth`: the top-level totals are the current month; `days` is the series for a
graph. Days without traffic are left out.

```json
{
  "month": "2027-01",
  "bytes_in": 12345678901,
  "bytes_out": 87432109876,
  "by_category": {
    "imap": { "bytes_in": 2000000000, "bytes_out": 82432109876 },
    "smtp": { "bytes_in": 3000000000, "bytes_out": 0 },
    "federation": { "bytes_in": 7345678901, "bytes_out": 5000000000 },
    "web": { "bytes_in": 0, "bytes_out": 0 },
    "turn_relay": { "bytes_in": 0, "bytes_out": 0 }
  },
  "since": "2026-12-17",
  "days": [
    { "day": "2027-01-15", "bytes_in": 5, "bytes_out": 40, "by_category": { } }
  ]
}
```

`GET /admin/bandwidth/users`: highest `bytes_in + bytes_out` first. `total_users` counts every
account with traffic that month, not only those returned. `by_category` has no `turn_relay`
here, because calls are not known per account.

```json
{
  "month": "2027-01",
  "users": [
    { "username": "alice@example.org", "bytes_in": 5, "bytes_out": 40, "by_category": { } }
  ],
  "total_users": 1
}
```

Planned: a site cap and per-user limits, and a summary block in `/admin/status`.

---

## Admin Web UI

Planned. Built in the `madmail-admin-web` repository (`external/madmail-admin-web`, embedded via `crates/chatmail-admin-web`).

| Page / widget | Content |
|---------------|---------|
| **Dashboard widget** | Month usage bar vs cap; sparkline last 7 days |
| **Bandwidth overview** | Stacked area chart by category (mail / TURN / iroh / federation) |
| **Per-user table** | Sortable: user, month total, breakdown by category, % of site |
| **Alerts** | Banner when usage > 80% of cap; link to top users |

Data source: admin JSON API only (no client-side aggregation of raw logs). Chart library: match existing admin-web stack (or Chart.js / uPlot).

---

## Prometheus (optional)

Extend `crates/chatmail-metrics` with counter vec:

```text
chatmail_bandwidth_bytes_total{category="imap", direction="out"}
```

Operators with Grafana can scrape `/metrics` in parallel with the admin UI. Admin graphs remain on the JSON API for deployments without Prometheus.

---

## Abuse prevention and policy

Measurement enables policy in later phases:

| Phase | Behaviour |
|-------|-----------|
| **Alerts** | Log + admin banner at 80% / 95% of `__BANDWIDTH_MONTHLY_CAP__` |
| **Per-user monthly caps** | Reject or throttle when exceeded |
| **Mail** | SMTP 452/553 or IMAP NO with clear code when user over cap |
| **TURN** | Stop issuing TURN METADATA for capped users; or limit concurrent allocations |
| **Rate limits** | Bytes per hour per user on IMAP FETCH (heavy downloaders) |

Bandwidth caps are **orthogonal** to storage quota (`max_storage`).

---

## Implementation phases

| Phase | Scope | Operator value |
|-------|--------|----------------|
| **0 — ops (no code)** | `vnstat`, provider graphs, `ss -unap` on TURN ports | Confirm TURN vs mail split before building |
| **1 — mail bytes** (done) | SMTP/IMAP/federation/web hooks, both tables, admin API | Identify file-heavy users |
| **2 — graphs** | Admin-web charts and per-user table | Trend visibility |
| **3 — TURN total** (done) | Byte meter on the TURN sockets | Explain call-driven spikes |
| **4 — TURN per-user** | METADATA → allocation correlation | Target call abusers |
| **5 — limits & alerts** | Caps, notifications, optional enforcement | Prevent provider suspension |

Phase **1 + 3** usually explains most of an unexpected 100 GB/month bill on a mail-only VPS.

---

## Design decisions

1. **Billing period** — calendar month UTC, which matches most VPS invoices.
2. **TLS/TCP overhead** — payload only; `nic_total` is planned for reconciliation.
3. **Double counting** — every transfer counts; no deduplication across protocols.
4. **Per-user detail** — monthly only, for privacy.
5. **Big files** — attachments travel over IMAP/SMTP. Files hosted elsewhere bypass the server.

---

## Implementation references

| Area | Path |
|------|------|
| Storage and queries | `crates/chatmail-db/src/bandwidth.rs` |
| Counters and flush | `crates/chatmail-state/src/bandwidth.rs`, `flusher.rs` |
| Admin resources | `crates/chatmail-admin/src/resources/bandwidth.rs` |
| Disk quota (not bandwidth) | `crates/chatmail-state/src/quota.rs` |
| Admin dispatch | `crates/chatmail-admin/src/resources/mod.rs` |
| Admin status (connections) | `crates/chatmail-admin/src/resources/status_storage.rs` |
| TURN credentials | `crates/chatmail-turn/src/credentials.rs` |
| TURN server spawn, byte meter | `crates/chatmail-turn/src/runner.rs`, `meter.rs` |
| IMAP METADATA turn line | `crates/chatmail-imap/src/session.rs` |
| SMTP DATA ingest | `crates/chatmail-smtp/src/session.rs` |
| Tables | `crates/chatmail-db/src/startup_tables.rs` |
| Scheduled jobs | `crates/chatmail-tasks/` |
| Admin Web embed | `crates/chatmail-admin-web/`, `external/madmail-admin-web` |

---

## Expected operator outcome

After full rollout, an operator should be able to answer:

- **Site:** “92 GB out this month — 61 GB TURN, 24 GB IMAP, 5 GB federation, 2 GB SMTP.”
- **Users:** “`alice@domain` 38 GB (mostly TURN); `bob@domain` 19 GB (IMAP attachments).”
- **Trend:** Weekend spikes → calls; weekday spikes → attachment sync.

That turns an opaque VPS suspension into actionable policy: cap TURN, warn heavy users, adjust pricing, or upgrade the plan.

## Related RFCs

Bandwidth counters attach to these protocol layers. Offline copies: [`RFC/README.md`](RFC/README.md).

| RFC | Topic | Local file |
|-----|-------|------------|
| [5321](https://datatracker.ietf.org/doc/html/rfc5321) | SMTP DATA bytes | [rfc5321.txt](RFC/rfc5321.txt) |
| [3501](https://datatracker.ietf.org/doc/html/rfc3501) | IMAP FETCH/APPEND bytes | [rfc3501.txt](RFC/rfc3501.txt) |
| [9110](https://datatracker.ietf.org/doc/html/rfc9110) | HTTP `/mxdeliv`, WebIMAP | [rfc9110.txt](RFC/rfc9110.txt) |
| [8656](https://datatracker.ietf.org/doc/html/rfc8656) | TURN relay traffic | [rfc8656.txt](RFC/rfc8656.txt) |
| [8489](https://datatracker.ietf.org/doc/html/rfc8489) | STUN binding traffic | [rfc8489.txt](RFC/rfc8489.txt) |
| [8445](https://datatracker.ietf.org/doc/html/rfc8445) | ICE (calls context) | [rfc8445.txt](RFC/rfc8445.txt) |
| [5464](https://datatracker.ietf.org/doc/html/rfc5464) | TURN discovery via METADATA | [rfc5464.txt](RFC/rfc5464.txt) |
| [8259](https://datatracker.ietf.org/doc/html/rfc8259) | Admin API JSON graphs | [rfc8259.txt](RFC/rfc8259.txt) |
