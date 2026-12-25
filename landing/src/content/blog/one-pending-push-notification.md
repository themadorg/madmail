---
title: "Keeping one pending push notification per address and token"
date: 2026-12-25
author: omidz4t
language: en
translation: one-pending-push-notification
description: "Why Madmail now coalesces pending push wake-ups per address and device token, matching chatmail/relay#1104."
---

When Delta Chat push notifications are enabled on a relay, every incoming message can trigger an HTTP wake-up request to `notifications.delta.chat`. That works quietly while the notification proxy responds quickly. When the proxy slows down, goes unreachable, or a mailbox receives a burst of group messages, queuing a separate job for every message creates unnecessary work.

In [PR #289](https://github.com/themadorg/madmail/pull/289) (closing [#288](https://github.com/themadorg/madmail/issues/288)), Madmail adopts the same safeguard recently merged upstream in [chatmail/relay#1104](https://github.com/chatmail/relay/pull/1104): keeping **at most one pending push notification per `(address, device token)` pair** at a time.

## Why repeated wake-ups pile up

A Chatmail push notification does not contain message text, sender metadata, or counts. The relay posts only the client's opaque encrypted device token so the phone wakes up and synchronizes new messages over IMAP.

Previously, if 30 messages arrived for the same user while the notification proxy was slow or down:

- Madmail wrote 30 separate files under `{state_dir}/pending_notifications/`.
- Each file spawned its own asynchronous retry loop with exponential backoff up to a 5-hour deadline.
- Once the notification proxy recovered, the relay sent 30 identical wake-up POSTs for the same device token.

Because one wake-up is enough for Delta Chat to fetch everything waiting in the mailbox, those extra files and requests added disk I/O, background tasks, and proxy load with no benefit to the user.

## What changed in `PushNotifier`

The change is localized to `crates/chatmail-push/src/notifier.rs` and preserves existing IMAP capabilities, CLI controls, database schema, and privacy guarantees:

- **In-flight reservation per `(address, token)`:** `PushNotifier` now tracks active pairs in an in-memory `DashSet<(String, String)>`. Before writing a queue file or spawning a delivery task, it checks whether `(username, token)` is already pending. If it is, the new delivery shares the existing wake-up job.
- **Independent mailboxes and devices:** Deduplication is keyed by both the mailbox address and the opaque device token. Multiple devices registered to the same account—or different accounts—remain completely independent.
- **Released as soon as a job finishes:** The reservation stays active while a notification is queued, sending, or retrying, and is removed as soon as the job ends (on HTTP `2xx`, `410 Gone` stale-token eviction, retry exhaustion, or the 5-hour deadline). If writing or renaming the queue file fails, the reservation is released immediately so the pair cannot get stuck.
- **Single-pass startup recovery:** `requeue_persistent()` now guards itself with an `AtomicBool` so startup recovery runs once, populates the pending set for recovered pairs, removes leftover `.tmp` files, and cleans up any duplicate queue files already on disk for the same `(address, token)` pair.

## Staying aligned with upstream Chatmail

Our goal for Madmail's push path is strict interoperability with Delta Chat and upstream `chatmail/relay`—without introducing incompatible behavior ahead of upstream. This change matches `chatmail/relay#1104` in scope:

- Device tokens stay opaque and encrypted.
- No new push endpoints, settings, or protocol extensions are introduced.
- Regression tests cover recovered duplicate files, coalescing during an in-flight request, independence across addresses and tokens, and queuing a fresh notification after completion.

For full details on how push notifications, modes, retries, and startup recovery work in Madmail, read the new [push notifications guide](/docs/guide/push-notifications) and the [`madmail push` CLI reference](/docs/guide/cli/push).
