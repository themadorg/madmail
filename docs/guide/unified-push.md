# UnifiedPush on Madmail

[فارسی](unified-push-fa.md)

Use **Admin → Services → UnifiedPush** to wake a compatible app when a mailbox receives
new mail. You need a device with a UnifiedPush distributor and an app that can
export a Web Push subscription and handle an encrypted `ping`. Ask the mailbox
owner before enrolling a device. Anyone who controls the receiving device can
observe when mail arrives.

## Choose a delivery path

| What the app provides | What to use in Services |
| --- | --- |
| A Web Push subscription with an endpoint, `p256dh` and `auth` | **UnifiedPush** for direct delivery |
| An encrypted IMAP device token | **Push notifications → Configure push proxy** for a compatible Chatmail notifier |
| Only a distributor URL or a server homepage | Ask the app for a complete subscription before enrolling it |

Both switches start off and work independently. Enabling both for the same
device may wake it twice. The [Delta Chat Android tracker](https://github.com/deltachat/deltachat-android/issues/4957)
reports Web Push disabled at the public notifier. Installing a distributor
alone cannot add subscription export to an app.

## How a wake-up travels

1. **On the device**, the app registers with its distributor. The push service
   issues a private endpoint. The app supplies its public encryption key and
   authentication secret alongside that endpoint.
2. **In Admin**, the operator associates that subscription with one existing
   mailbox. Madmail keeps its VAPID signing key on the server.
3. **When mail arrives**, Madmail stores the message locally. For an enrolled
   recipient other than the sender, it encrypts the word `ping`, signs the Web
   Push request and posts it to the subscription endpoint over HTTPS.
4. **At the push service**, the request identifies the subscription. The service
   passes the encrypted wake-up to the distributor on the device.
5. **Back in the app**, the app decrypts the ping and connects to Madmail to
   fetch mail. The ping contains no sender, recipient, subject or message text.

The push service sees the relay IP, endpoint, timing and VAPID contact address.
A successful HTTP response confirms acceptance by that service. Check the
device to confirm delivery and mail synchronization.

## Connect a device

1. Open **Admin → Services → UnifiedPush**. Enter the trusted HTTPS origin,
   for example `https://push.example.org`, and an operator contact email.
   Use the service's host on port 443, without a path or query. Select **Save**.
2. Copy the **VAPID public key** into the compatible app when creating its
   subscription. If the subscription is bound to another application server
   key, register again with this key.
3. Ask the owner to share the subscription privately. Enter the exact mailbox
   address and paste the subscription JSON. This example shows the shape only.

   ```json
   {
     "endpoint": "https://push.example.org/private-subscription-path",
     "keys": {
       "p256dh": "<base64url uncompressed P-256 public key>",
       "auth": "<base64url 16-byte authentication secret>"
     }
   }
   ```

4. Select **Add or replace subscription**. The endpoint must match the saved
   origin. Saving another subscription for that address replaces the previous one.
5. Select **Send test ping** while automatic delivery is off. Confirm the app
   received it, then turn on **UnifiedPush**. Send mail from a different account
   and check that the app fetches it. No restart is required.

## Operate and troubleshoot

- **No public key** — Save the origin and contact first. The key stays stable
  across restarts. Protect the settings database and backups. They contain the
  signing key and private subscriptions. Never paste subscription JSON into
  an issue, log or public chat.
- **Test fails** — Check the mailbox and origin, TLS certificate and network
  access. HTTP 401 or 403 can indicate a VAPID mismatch. For 404 or 410,
  obtain a fresh subscription. After a password change, enroll the mailbox again.
- **Test succeeds but mail does not wake the app** — Check the switch, the
  recipient address and the distributor's background access. A self-sent
  message does not trigger a wake-up.
- **Pause or revoke** — Turn off the switch to stop new automatic requests.
  Test pings remain available. Select **Remove** to forget a subscription.
  Remove all subscriptions before switching to another origin.
- **Capacity** — One subscription per mailbox, up to 256 mailboxes on one
  trusted origin. Direct delivery is best effort. Madmail sends at most 32
  concurrent automatic requests, skips duplicate in-flight wake-ups and does
  not retry missed pings. Mail remains available through normal synchronization.

## How the IMAP proxy differs

With [XDELTAPUSH](cli/push.md), the app registers an opaque device token over
IMAP. Madmail forwards that token to a Chatmail notifier that holds the
corresponding decryption key. Madmail cannot extract a distributor endpoint
from it. Changing the proxy affects all IMAP tokens, including pending retries.

The [proposed v2 format](https://github.com/chatmail/relay/pull/1100) lets a
device replace an old token by ID. It does not provide a Web Push subscription.
Madmail forwards opaque tokens unchanged. Direct subscriptions are replaced
explicitly in Admin.

See [UnifiedPush security and privacy](https://unifiedpush.org/news/20250513_push_security_privacy/)
and the [push design and admin API](../TDD/23-push-notifications.md).
