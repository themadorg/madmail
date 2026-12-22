# Admin Interface and Command Line Tools

Configuration precedence is **environment → explicit file setting → database → defaults**. A `CHATMAIL_*` variable, a `.conf` `settings { }` entry, or a top-level TOML setting protects its value from database-backed commands. Listener lines and other module directives are file defaults these commands override. File/environment changes require restart. See [configuration sources and migration](../../guide/configuration.md).

Once your chatmail server is running, you will spend most of your time in the admin tools.

There are two main ways to manage a server:

1. The web admin dashboard (common choice for day-to-day work)
2. The `madmail` command-line tool

Both talk to the same underlying system.

The application database defaults to SQLite (`credentials.db` / `chatmail.db`). PostgreSQL is optional — [PostgreSQL operator guide](./18-postgres.md). Copy an existing SQLite application database with `madmail db sqlite-to-postgres`; changing `driver` alone does not move rows.

One particularly useful CLI command for production servers is `madmail upgrade` (see the Quick Start guide for how signed binary upgrades work).

## Installation and host repair

The [full CLI index](../../guide/cli/README.md) documents operator commands.
For installation, use the [complete `install` reference](../../guide/cli/install.md):
`--system` provisions a Unix service even at custom paths; `--local` bootstraps
application files without host provisioning. `--user-only` repairs an existing
account and permissions; `--systemd-only` replaces its unit and reloads systemd.
Repair modes preserve application file contents and never start services.

Use the [Quick Setup examples](02-quick-start.md#custom-paths-and-targeted-repair)
and [repair prerequisites](../../guide/cli/install.md#repair-only-the-service-account-or-systemd-unit).
Full install rewrites configuration; skip flags do not make it a targeted repair.

## The Web Admin Dashboard

This is the graphical way to manage the server **when the admin SPA is embedded and enabled**.

### Accessing It

On **Linux** release builds that include the admin-web SPA (e.g. `make build-with-admin-web` / many official packages), the dashboard is served from the same binary at:

```
https://your-server/admin/
```

(or a custom path you configure). Enable with `madmail admin-web enable` if the path returns 404.

**Windows** CI/Release packages currently **do not** embed the admin SPA. Opening `/admin` will not give you a dashboard, and browser **GET** on `/api/admin` returns **405** (that endpoint is **POST-only** JSON). Use the **CLI** and the admin token instead (see [Quick Start — Windows](./02-quick-start.md)).

You log in (or call the API) with the **admin token** — a long random string in the `admin_token` file on the server (Linux: often under `/var/lib/madmail/`; Windows: `%ProgramData%\Madmail\data\admin_token`).

### What You Can Do in the Web Interface

Typical sections include:

- **Accounts** — list users, see last login, storage usage, create or delete accounts
- **Registration** — open or close public registration, manage registration tokens
- **Blocklist** — ban users (they can no longer log in or receive mail)
- **Federation** — see which other servers you talk to, success/failure rates, latency
- **Quota & Limits** — change default storage quota, message size limit
- **Settings / Toggles** — turn registration on/off, enable/disable TURN, change logging behavior, etc.
- **Queue** — inspect the outbound delivery queue
- **Status** — what listeners are actually running, basic health

Most changes take effect quickly (often without a full restart).

### Alternative: Hosted Admin Panel

If you don’t want to embed the admin web UI in the binary (or want the latest version without rebuilding), you can use the publicly hosted admin panel at:

**https://admin.madmail.chat**

This is the same SvelteKit SPA from the [madmail-admin-web](https://github.com/themadorg/madmail-admin-web) repository, kept up to date automatically via CI/CD.

You simply enter your server’s admin API URL (for example `https://your-server/api/admin` or your custom path) and your admin token. The panel connects directly to *your* server — your data never leaves your instance.

This is useful for managing your server from any device or when running a minimal installation without the embedded UI.

### Managing the Admin Web via CLI

The admin web interface is controlled through simple CLI commands. Use these commands to enable or customize it.

```bash
# See current status
madmail admin-web status

# Make the admin interface available (usually at /admin)
madmail admin-web enable

# Hide the admin interface (returns 404)
madmail admin-web disable

# Use a custom (and more secure) path instead of the default /admin
madmail admin-web path /admin-xyz123

# Reset the path back to the default
madmail admin-web path --reset
```

**Recommendation**: On any public server, it is strongly advised to change the admin path away from the default `/admin` using the command above.

These commands update settings in the database. After running them, usually do:

```bash
madmail reload
```

to apply the changes without a full restart.

## The Command Line (`madmail`)

The same binary that runs the server also contains a rich set of management commands. The CLI is especially useful for scripting, automation, or when you only have SSH access.

```bash
# See everything the CLI can do
madmail --help
```

### Basic Information

```bash
madmail version
madmail status                  # overall server status
madmail status --details        # per-port breakdown
```

### Admin Token & Admin Web

```bash
madmail admin-token             # display the admin bearer token
madmail admin-web status
madmail admin-web enable
madmail admin-web disable
madmail admin-web path /my-secret-admin
madmail admin-web path --reset
```

### Accounts & Users

```bash
madmail accounts list
madmail accounts info alice@example.org
madmail accounts create alice@example.org
madmail accounts delete alice@example.org --yes
madmail accounts ban bob@example.org --reason "spam"
madmail accounts unban bob@example.org --yes
madmail accounts ban-list
```

### Registration Control

```bash
madmail registration open
madmail registration closed
madmail registration status

# Registration tokens (for invite-only)
madmail registration-tokens create --max-uses 5 --comment "Team Berlin" --expires 72h
madmail registration-tokens list
madmail registration-tokens delete <token>
```

### Blocklist

```bash
madmail blocklist add baduser@example.org --reason "spam"
madmail blocklist list
madmail blocklist remove baduser@example.org --yes
```

### Federation & Delivery

```bash
madmail federation list
madmail federation status
madmail federation policy accept
madmail federation block example.com
madmail federation allow example.com
madmail federation dismiss example.com      # silent accept but drop
madmail federation dismiss-list

# Outbound queue
madmail queue list
```

### Endpoint Rewrite / Exchangers (advanced routing)

```bash
madmail endpoint-cache list
madmail endpoint-cache set a.com b.com --comment "Route via partner"
madmail endpoint-cache remove a.com
```

### Certificates

```bash
madmail certificate status
madmail certificate self-signed
madmail certificate acme --email you@example.com
```

### Ports & Limits

```bash
madmail port status
madmail port smtp set 2525
madmail port https local

madmail message-size status
madmail message-size set 50M
```

### Maintenance & Tasks

```bash
madmail tasks list
madmail tasks run prune-old-messages
madmail tasks run-all
```

### Other Useful Commands

```bash
madmail reload                     # apply most config/DB changes without full restart
madmail upgrade <path-or-url>      # securely upgrade using signed binaries
madmail html-serve /path/to/custom/www   # serve custom HTML instead of built-in UI
madmail html-export /backup/www    # export the default web files
```

**Windows** (paths and service differ; use elevated PowerShell):

```powershell
$m = "C:\Program Files\Madmail\madmail.exe"
$cfg = "--config"; $c = "$env:ProgramData\Madmail\config\madmail.conf"
$st = "--state-dir"; $s = "$env:ProgramData\Madmail\data"

& $m $cfg $c $st $s admin-token
& $m $cfg $c $st $s service status
& $m $cfg $c $st $s html-export "$env:ProgramData\Madmail\www"
& $m $cfg $c $st $s html-serve "$env:ProgramData\Madmail\www"
Restart-Service Madmail
```

Custom public pages: [Customizing HTML pages](./17-customizing-html-pages.md).  
Installer / Defender / UAC: [Windows packaging](../../../packaging/windows/README.md).

### Tips

- Almost every command supports `--help` (e.g. `madmail accounts --help` or `madmail registration-tokens create --help`).
- On **Linux**, many operators use the **admin web dashboard** when it is enabled and embedded. On **Windows** release builds the admin SPA is typically **not** embedded — use the **CLI** and `POST /api/admin` with the admin token (see [Quick Start — Windows](./02-quick-start.md)).
- After changing ports, paths, or certain settings, a `madmail reload` (or full restart / `Restart-Service Madmail`) is often required.

For the complete list of subcommands and flags, run `madmail --help`.

### CLI vs Web Interface

- Use the **public website** (`/`, `/new`, `/docs/`) for end users; customize it with `www_dir` / `html-serve`.
- Use the **admin SPA** (`/admin`) when your build includes it and it is enabled — not always available on Windows packages.
- Use the **CLI** for scripting, automation, SSH/RDP-only access, and when the admin SPA is unavailable.
- The admin SPA (when present) and CLI both talk to the same admin API / DB settings.

## The Admin API (How Everything Works)

Both the web admin dashboard and all the `madmail` CLI commands (accounts, blocklist, federation, quota, settings, etc.) talk to the **same backend**:

```
POST /api/admin
Authorization: Bearer <admin-token>
Content-Type: application/json
```

Example request body:

```json
{ "method": "accounts.list" }
```

### Getting the Admin Token

The token is stored in the file `admin_token` on the server. You can view it with:

```bash
madmail admin-token
```

You must be root (or have access to the file) to read it.

### Security Note

- This single API endpoint is the only way to manage the server remotely.
- The web UI and CLI are just convenient frontends for this API.
- For better security on public servers, always change the admin web path away from the default using `madmail admin-web path /something`.

You normally don’t need to call the raw API yourself — the web interface and CLI commands are sufficient for almost all administration tasks.

## Common Administrative Tasks

**“I want to let a specific person register but keep registration closed for everyone else”**

→ Create a registration token with 1 use and send them the link or the token.

**“Someone is abusing the server”**

→ Add them to the blocklist (web or CLI). They immediately lose the ability to log in or receive mail.

**“I need to see why messages to a certain domain are failing”**

→ Look at the federation stats in the admin interface (or `madmail federation stats`).

**“I changed something in the config file”**

→ In many cases you can just run `madmail reload`. For some changes (new listeners, TLS certificates) a full restart is safer.

## Security Notes for Admins

### Rotate the Admin Token Regularly

The admin token gives full control over the server. It is strongly recommended to **rotate it at least once per week**.

**How to rotate the token:**

1. Stop the server:
   ```bash
   systemctl stop madmail
   ```

2. Delete the current token file:
   ```bash
   rm /var/lib/maddy/admin_token     # adjust path if you use a different state_dir
   ```

3. Start the server again:
   ```bash
   systemctl start madmail
   ```

4. The server will automatically generate a new strong random token on the next request that needs it.

5. Retrieve the new token:
   ```bash
   madmail admin-token
   ```

Store the new token securely and update any scripts or automation that use it.

### Use Non-Default Paths (Strongly Recommended)

By default the Admin API is available at `/api/admin` and the Admin Web UI is usually at `/admin`.

On any public-facing server, **change both paths**:

- **Admin API path**: Set in your `chatmail.toml` (or via the `admin_path` setting):
  ```toml
  admin_path = "/api/very-secret-xyz123"
  ```
  Then reload:
  ```bash
  madmail reload
  ```

- **Admin Web path**: Use the CLI:
  ```bash
  madmail admin-web path /admin-panel-abc987
  madmail reload
  ```

After changing the web path, you will access the dashboard at:
```
https://your-server/admin-panel-abc987/
```

Using non-default paths makes automated attacks and casual discovery much harder.

## Operator webhooks

In **Services → Operator webhooks**, configure an HTTPS receiver, optionally set
an HMAC signing secret, enable account registration and/or quota alerts, then
save and enable the service. It is off by default. Leave the secret field blank
to keep the current key; use **Remove the current secret** to clear it. The key
is never shown back to the browser. **Send test webhook** uses saved settings and
shows delivery counters, including failed attempts and capacity drops.

Registrations from JIT login, `/new`, or the admin account API report username,
time, and source. Host-side CLI account creation does not emit these runtime
events. Quota alerts report username, usage, limit, incoming size, and
rejection path; repeated rejections for one user coalesce for one hour. Neither
payload contains a password or message body. The URL and settings are operator
only, never displayed on public registration pages.

The authenticated RPC resource is `/admin/services/webhooks`: GET reads settings,
PUT makes partial updates, and POST with `{"action":"test"}` tests the receiver.
For example, send this envelope to your configured admin API path:

```json
{
  "method": "PUT",
  "resource": "/admin/services/webhooks",
  "headers": { "Authorization": "Bearer <admin-token>" },
  "body": {
    "enabled": true,
    "url": "https://hooks.example.org/madmail",
    "secret": "<signing-key>",
    "event_user_registered": true,
    "event_quota_exceeded": true,
    "timeout_seconds": 5,
    "retry_attempts": 2
  }
}
```

Receivers verify `X-Madmail-Signature: sha256=<hex>` as HMAC-SHA256 over the raw
JSON request body. Protect the receiver and signing key, validate the signed
Unix timestamp, and handle retries without duplicating automation. HTTP is
permitted only for loopback testing; production receivers use HTTPS.

Settings persist in the DB and take effect immediately. Delivery is asynchronous
and bounded so a slow receiver does not block mail or login. This is a best-effort
notification service: pending events and dedup state do not survive a process
restart, and overload can drop alerts. Counters are runtime state. See the
[design and delivery contract](../../TDD/25-operator-webhooks.md) for retry,
payload and security details.

For complete API examples and troubleshooting, see the
[operator webhook guide](../../guide/operator-webhooks.md).

## Next

- Common problems and how to diagnose them: [Troubleshooting](./10-troubleshooting.md)
- Understanding the privacy implications of being an admin: [Privacy & Security](./04-privacy-and-security.md)

## Direct UnifiedPush

For a compatible app that exports a Web Push subscription, use **Admin → Services → UnifiedPush**.
Follow the [setup, delivery flow and troubleshooting guide](../../guide/unified-push.md).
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
