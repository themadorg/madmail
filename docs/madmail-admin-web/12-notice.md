# Notice (`/notice`)

**Source:** `src/routes/notice/+page.svelte`

## Purpose

Send an **admin notice** to one user or all registered users.

**Preferred on chatmail:** set `MADMAIL_NOTICES_DC_URL` (e.g. `http://127.0.0.1:17925`) to a local helper that sends through a `notices@` Delta Chat account. Encryption then matches SecureJoin contacts (`delivery: deltachat`). Empty `recipient` means all e2e-ready contacts on that account, not every password user.

**Fallback:** PGP/MIME into the recipient maildir when a public key is available (`recipient_key`, stored Autocrypt / `/admin/keys`, WKD, or maildir harvest). Plaintext requires `force_plaintext` and is **not shown** in Delta Chat on chatmail servers. The server stores **public keys only** (`autocrypt_peers`); private keys never leave the client.

## Data loaded

| When | Loader | API |
|------|--------|-----|
| Page mount | `store.loadOverview()` | `GET /admin/overview` |
| Prefetch / refresh | Same | Same |
| Key coverage | Optional | `GET /admin/notice` or `GET /admin/keys` |

Uses `overview.users.registered` for broadcast recipient count. `GET /admin/notice` also returns `with_keys` / `without_keys` (password users ∩ `autocrypt_peers`).

## Form fields

| Field | Required | Notes |
|-------|----------|-------|
| Mode | Yes | **All users** or **Single recipient** |
| Recipient | Single mode | Email address |
| Subject | Yes | Plain text |
| Body | Yes | Plain text (textarea) |

## Keys API (`/admin/keys`)

Register or remove **public** OpenPGP keys so encrypted notices (and WKD) work without per-send `recipient_key`.

| Method | Body | Response |
|--------|------|----------|
| GET | — | `{ total_users, with_keys, without_keys, keys: [{addr, updated_at}], invite_path }` |
| POST | `{ "addr", "key" }` | Upsert armored pubkey or Autocrypt keydata into `autocrypt_peers` |
| DELETE | `{ "addr" }` | Remove stored peer |

`invite_path` is `/.well-known/openpgpkey` (WKD direct method: `policy` + `hu/{hash}`).

## Send API

| Mode | API | Body |
|------|-----|------|
| Broadcast | `POST` | `/admin/notice` — `{ "subject", "body", "recipient": "" }` |
| Single | `POST` | `/admin/notice` — `{ "subject", "body", "recipient": "user@domain", "recipient_key"?: "…" }` |

**Response body:** `{ "sent": N, "failed": M, "encrypted": N, "plaintext": N, "delivery"?: "deltachat"|"encrypted"|"plaintext", "errors"?: ["..."], "warnings"?: ["..."] }`

When `MADMAIL_NOTICES_DC_URL` is set and `recipient_key` / `force_plaintext` are not used, Madmail forwards the send to that helper and returns its counts.

When a recipient has no discoverable key on the PGP path, that address is counted in `failed` with an error explaining WKD / Autocrypt / `recipient_key`.

Modern Delta Chat on chatmail sends `multipart/encrypted` with `To: "hidden-recipients"` and **no cleartext Autocrypt header**, so ordinary user-to-user traffic does not populate `autocrypt_peers`. Messaging other users once is not enough; use SecureJoin to `notices@`, `POST /admin/keys`, pass `recipient_key`, or rely on published WKD.

Broadcast requires confirmation modal showing total user count.

## Typical usage

- Register user public keys via `/admin/keys` before a maintenance broadcast
- Announce maintenance windows to all users
- Notify a single account about quota or policy issues
- Review `failed` / `without_keys` counts after send