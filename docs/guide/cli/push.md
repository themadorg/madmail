# `push`

Delta Chat push notifications via IMAP `XDELTAPUSH` (`__PUSH_MODE__`).


## Synopsis

```bash
madmail push <status|auto|on|off>
```

## Global flags

| Flag | Alias | Environment | Default | Description |
|------|-------|-------------|---------|-------------|
| `--config` | — | `CHATMAIL_CONFIG` | `/etc/madmail/madmail.conf` (or `./data/chatmail.toml` when present) | Path to the server config file |
| `--state-dir` | `--libexec` | `CHATMAIL_STATE_DIR` | `/var/lib/madmail` (or `./data` when it contains state) | Persistent state directory (`credentials.db`, maildirs, `admin_token`, …) |


## Subcommands

| Subcommand | Description |
|------------|-------------|
| `status` | Mode, runtime status, failure counters |
| `auto` | Enabled until 5 consecutive notification-proxy failures (default) |
| `on` | Force push on |
| `off` | Force push off |

## Examples

```bash
madmail push status
madmail push auto
madmail push off
madmail reload
```

After changing settings stored in the database, run:

```bash
madmail reload
```

to apply listener and HTTP route changes without a full process restart.


Auto mode disables push after **5** consecutive failures (>20s timeout or HTTP error from the notification proxy).

## Subcommand pages

- [`auto`](push-auto.md) — `madmail push auto`
- [`off`](push-off.md) — `madmail push off`
- [`on`](push-on.md) — `madmail push on`
- [`status`](push-status.md) — `madmail push status`

## JSON output (`--json`)

```bash
madmail push --json
```

Success stdout:

```json
{"ok": true, "command": "push", "data": { ... }}
```

Schema: [json-output.md](json-output.md#push).


---
[← CLI index](README.md) · [Global flags](global-flags.md)

[Source: `crates/chatmail/src/ctl/push.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/ctl/push.rs)

## Direct UnifiedPush

For a compatible app that exports a Web Push subscription, use **Admin → Services → UnifiedPush**.
Follow the [setup, delivery flow and troubleshooting guide](../unified-push.md).
The CLI push mode and proxy controls below apply only to IMAP device tokens.

## Configure a push proxy

Push starts off. In **Admin → Services → Push notifications**, select **Configure push proxy**.
Enter a trusted Chatmail notifier URL such as `https://push.example.org/notify` and save.
Clear the field and save to restore `https://notifications.delta.chat/notify`.
The URL applies to **all IMAP tokens**, including pending retries. Changing it does not enable push.
Use the adjacent switch to enable automatic mode, then apply the suggested reload for IMAP.

For UnifiedPush, use a compatible client and distributor, plus a Web Push enabled
[Chatmail notifier](https://github.com/chatmail/notifiers) with the private key matching
the public key used by the client. A distributor subscription URL will not work here.
An incompatible proxy can interrupt existing mobile notifications. The
[Delta Chat Android tracker](https://github.com/deltachat/deltachat-android/issues/4957)
reports Web Push disabled on the public proxy. A successful proxy response alone
does not confirm a device wake-up.
