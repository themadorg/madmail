# Notice (`/notice`)

**Source:** `src/routes/notice/+page.svelte`

## Purpose

Send an **admin notice email** to one user or all registered users. Messages are delivered as **PGP/MIME-encrypted** mail when a recipient OpenPGP key is available (`recipient_key`, stored Autocrypt from prior SMTP, WKD, or maildir harvest). Plaintext requires `force_plaintext` and is **not shown** in Delta Chat on chatmail servers.

## Data loaded

| When | Loader | API |
|------|--------|-----|
| Page mount | `store.loadOverview()` | `GET /admin/overview` |
| Prefetch / refresh | Same | Same |

Uses `overview.users.registered` for broadcast recipient count.

## Form fields

| Field | Required | Notes |
|-------|----------|-------|
| Mode | Yes | **All users** or **Single recipient** |
| Recipient | Single mode | Email address |
| Subject | Yes | Plain text |
| Body | Yes | Plain text (textarea) |

## Send API

| Mode | API | Body |
|------|-----|------|
| Broadcast | `POST` | `/admin/notice` — `{ "subject", "body", "recipient": "" }` |
| Single | `POST` | `/admin/notice` — `{ "subject", "body", "recipient": "user@domain", "recipient_key"?: "…" }` |

**Response body:** `{ "sent": N, "failed": M, "encrypted": N, "plaintext": N, "errors"?: ["..."], "warnings"?: ["..."] }`

When a recipient has no discoverable key, that address is counted in `failed` with an error explaining WKD / Autocrypt / `recipient_key`.

Broadcast requires confirmation modal showing total user count.

## Typical usage

- Announce maintenance windows to all users
- Notify a single account about quota or policy issues
- Review `failed` count and per-address errors after send