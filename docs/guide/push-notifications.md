# Push notifications

[فارسی](push-notifications-fa.md) · [Русский](push-notifications-ru.md)

Madmail wakes mobile Delta Chat clients using the Chatmail push protocol (`XDELTAPUSH`). When enabled, clients register an opaque encrypted device token over IMAP, and Madmail sends a wake-up request to `https://notifications.delta.chat/notify` whenever inbound mail arrives for that mailbox.

## How push notifications work

1. After authentication, if push is enabled, IMAP advertises `XDELTAPUSH` and `METADATA`. Pre-auth responses do not advertise push capabilities.
2. Delta Chat stores its encrypted device token with `SETMETADATA INBOX (/private/devicetoken "...")`. An account can register tokens for multiple devices.
3. When inbound mail arrives (and is not self-sent), Madmail queues a wake-up notification for each registered device token of that recipient.
4. `PushNotifier` sends an HTTP `POST` to `https://notifications.delta.chat/notify` whose body is only the raw opaque token string. No message body, subject, sender, or mailbox metadata is sent.
5. On HTTP `2xx`, Madmail records a successful delivery and deletes the pending queue file. On `410 Gone`, Madmail deletes the stale token from the database and in-memory cache.

## One pending notification per address and token

Aligned with [chatmail/relay#1104](https://github.com/chatmail/relay/pull/1104), Madmail keeps **at most one pending notification per `(address, device token)` pair** at a time:

- **Coalesced while active:** If a notification for `(address, token)` is already queued, being sent, or waiting for a retry, additional messages for that same pair do not create extra queue files or extra HTTP requests.
- **Independent addresses and devices:** Different mailboxes and different device tokens registered to the same mailbox are tracked separately, so one slow or pending device never blocks another.
- **Fresh notification after completion:** As soon as the active job finishes (delivered, evicted with `410 Gone`, or dropped after exhausting retries or the 5-hour deadline), the pair is released and the next inbound message triggers a new wake-up.
- **Startup recovery deduplication:** On restart, Madmail scans `{state_dir}/pending_notifications/` once, restores pending `(address, token)` pairs, removes leftover `.tmp` files, and deletes duplicate queue files for the same pair.

Because a Delta Chat push notification is a wake-up signal rather than message content, coalescing repeated deliveries prevents queue file pile-up and redundant requests during notification-proxy outages or busy group chats without delaying message sync.

## Retries, persistence, and modes

- Pending jobs are stored on disk under `{state_dir}/pending_notifications/` so unsent wake-ups survive restarts.
- Each HTTP request uses a **20-second** timeout. Failed deliveries retry with exponential backoff starting at **8 seconds**, up to **24 attempts** or a **5-hour** deadline.
- Push is **off** by default. Operators can manage the mode from the CLI or admin panel:

| Mode | Behavior |
|------|----------|
| `off` | Default. Push notifications are disabled and `XDELTAPUSH` is not advertised. |
| `auto` | Enabled with a circuit breaker: after **5 consecutive** failed notification jobs, Madmail automatically switches push back to `off`. |
| `on` | Enabled without the automatic circuit breaker. |

```bash
madmail push status
madmail push auto
madmail reload
```

Run `madmail reload` after changing the push mode so post-auth IMAP capabilities reflect the updated setting.

## Related documentation

- [CLI reference: `madmail push`](cli/push.md)
- [Technical design: Push notifications (XDELTAPUSH)](../TDD/23-push-notifications.md)
