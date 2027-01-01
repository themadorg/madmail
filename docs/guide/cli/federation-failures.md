# `madmail federation failures`

Parent: [`federation`](federation.md)

Show why outbound federation deliveries failed, as counts per recipient domain and reason.

A delivery is counted when the outbound queue gives up on it, which is also when a local sender gets a delivery report. Each failed recipient counts once. A failed attempt that will be retried is not counted; [`federation status`](federation-status.md) shows attempts per transport.

Only the recipient domain, the reason code, the hour, and the count are stored. No addresses, message IDs, or error text are kept. Counts older than 30 days are deleted. The sender's delivery report has the full error text.

## Synopsis

```bash
madmail federation failures [--since DURATION] [--domain DOMAIN]
```

## Options

| Option | Default | Description |
|--------|---------|-------------|
| `--since <DURATION>` | `24h` | Window to report, such as `1h`, `24h`, or `7d`. At most `30d`. Counts are hourly, so the start is rounded down to the hour. |
| `--domain <DOMAIN>` | all | Only show this recipient domain. An IP address works with or without brackets. |

## Reasons

| Reason | Meaning | What to check |
|--------|---------|---------------|
| `federation_policy` | This server's accept/reject domain policy refused a message that was already queued. | [`federation list`](federation-list.md) |
| `transport_policy` | The outbound transport policy left no usable path. This includes a server that has no `/mxdeliv` when `smtp` is blocked, because no other path is left. | [`federation transport`](federation-transport.md) |
| `remote_rejected` | The other server was reached and refused the message, for example because it blocks this server or does not know the recipient. | The sender's delivery report, which has the other server's answer |
| `bad_address` | The recipient address has no domain, such as `user@`. It is listed under the domain `(none)`. | The sender's delivery report |
| `gave_up` | Temporary errors until `max_tries` was reached, such as no connection or a busy server. | Whether the other server is reachable |
| `expired` | The message passed the maximum time in the queue. | Whether the other server is reachable |

A recipient that the domain policy refuses at submission never enters the queue. The sending client gets the error directly, and it is not counted here.

## Examples

```bash
madmail federation failures
madmail federation failures --since 7d
madmail federation failures --since 30d --domain example.org
```

## JSON output (`--json`)

```bash
madmail federation failures --json
```

Success stdout:

```json
{"ok": true, "command": "federation failures", "data": { ... }}
```

Schema: [json-output.md](json-output.md#federation-failures).


---
[← `federation`](federation.md) · [CLI index](README.md) · [Global flags](global-flags.md)

[Source: `crates/chatmail/src/ctl/federation.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/ctl/federation.rs)
