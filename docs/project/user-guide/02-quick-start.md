# Quick Start: Running a Chatmail Server

This guide walks through practical paths to a working chatmail server, from completely local testing to a public deployment.

## Quick Setup

Download the release binary for your architecture, then install and start the service:

```bash
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fsSL "https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-${ARCH}" \
  -o madmail
chmod +x madmail
```

### With a public IP (no domain)

Trusted TLS via Let's Encrypt IP certificate (~6-day renewal, port 80 required):

```bash
sudo ./madmail install --simple --ip YOUR_IP \
  --auto-ip-cert \
  --acme-email you@example.com \
  --lang en
sudo systemctl enable madmail
sudo systemctl start madmail
```

> Replace `YOUR_IP` with your server's public IPv4 or IPv6 address.

Self-signed TLS (testing / internal — omit `--auto-ip-cert`):

```bash
sudo ./madmail install --simple --ip YOUR_IP --lang en
sudo systemctl enable madmail
sudo systemctl start madmail
```

### With a domain

Standard Let's Encrypt certificate (90-day renewal, DNS must point to your server):

```bash
sudo ./madmail install --simple --domain mail.example.org \
  --acme-email you@example.com \
  --lang en
sudo systemctl enable madmail
sudo systemctl start madmail
```

> Replace `mail.example.org` with your hostname and `you@example.com` with a valid contact email.

Before install, create an **`A`/`AAAA`** record for the hostname pointing at your server. After install, add **`MX`** and (optionally) SPF/DKIM/DMARC — see [DNS and Mail Authentication](./12-dns-mail-auth.md).

If both A and AAAA exist and you omit `--ip`, install sets `$(public_ip)` (TURN / discovery) from a **public IPv4** when available. To advertise IPv6 for TURN instead, pass `--ip` with that address.

### Custom paths and targeted repair

For a new Unix service at custom paths, select `--system` explicitly:

```bash
sudo ./madmail install --simple --system --domain mail.example.org \
  --acme-email admin@example.org \
  --config-dir /var/xyzzy/etc/madmail --state-dir /var/xyzzy/lib/madmail \
  --binary-path /var/xyzzy/bin/madmail --dry-run
```

Review the plan, rerun without `--dry-run`, then `sudo systemctl enable --now madmail`.
Use `--local` for application bootstrap without host users or systemd changes.
Running as root alone does not select system mode for custom paths.

For an **existing installation**, avoid rerunning full bootstrap just to fix its
account or unit. Stop the service if present, then run the needed repair:

```bash
sudo ./madmail install --user-only \
  --config-dir /var/xyzzy/etc/madmail --state-dir /var/xyzzy/lib/madmail
sudo ./madmail install --systemd-only \
  --config-dir /var/xyzzy/etc/madmail --state-dir /var/xyzzy/lib/madmail \
  --binary-path /var/xyzzy/bin/madmail
```

Account repair fixes user/group and permissions. Unit repair replaces the unit and
reloads systemd. Both preserve config, database, certificate and binary contents;
start the service explicitly afterward. Use the original executable name and paths.

[Complete CLI reference and all flags](../../guide/cli/install.md) · [Mode comparison](../../guide/cli/install.md#choose-the-operation) · [Repair prerequisites](../../guide/cli/install.md#repair-only-the-service-account-or-systemd-unit)

### Windows

Prefer the **setup wizard** when available (`madmail-windows-amd64-setup.exe` from the GitHub **Release** assets), or use the CLI.

**UAC / SmartScreen / Defender:** binaries are **unsigned**. Approve UAC (**Yes** / run setup **as administrator**). If SmartScreen says “Windows protected your PC”, use **More info → Run anyway** only for artifacts you trust from this repo. Defender may false-positive (e.g. Bearfoos) — exclusions and restore steps: [packaging/windows/README.md](../../../packaging/windows/README.md#windows-defender-smartscreen-and-uac).

```powershell
# After placing madmail.exe on the machine (elevated PowerShell recommended)
.\madmail.exe install --simple --ip YOUR_IP --tls-mode self_signed --lang en `
  --install-service --start-service --firewall

# Optional tray
.\madmail-tray.exe install-autostart
.\madmail-tray.exe
```

Defaults:

| Item | Path |
|------|------|
| Config / certs | `%ProgramData%\Madmail\config\` |
| State / token | `%ProgramData%\Madmail\data\` |
| Service name | `Madmail` |

Useful commands: `madmail service status`, `madmail admin-token`, `madmail firewall apply`, `madmail-tray --smoke-exit`.

Admin: use the **CLI** and **`POST /api/admin`** with the bearer token. Current Windows packages do **not** embed the admin-web SPA at `/admin` (browser GET on `/api/admin` returns **405**).

**Custom public HTML** (`/`, `/new`, `/docs/`, …): export defaults to `%ProgramData%\Madmail\www`, run `html-serve`, restart the service — see [Customizing HTML pages](./17-customizing-html-pages.md#windows).

Packaging and build notes: [packaging/windows/README.md](../../../packaging/windows/README.md).  
Manual release checklist: [packaging/windows/MANUAL-CHECKLIST.md](../../../packaging/windows/MANUAL-CHECKLIST.md).  
Epic: [#103](https://github.com/themadorg/madmail/issues/103).

More detail:

- [Simple IP + ACME install](../../install-simple-ip-acme.md)
- [IP vs domain deployment](./11-deployment-ip-domain-certs.md)
- [DNS, SPF, DKIM, federation](./12-dns-mail-auth.md)
- [Customizing HTML pages](./17-customizing-html-pages.md)
- [Local development](../../local-dev.md)
- [Windows packaging](../../../packaging/windows/README.md)

## Local Testing (for Operators)

If you just want to test the server locally as an operator (without building from source), a typical approach is to use a pre-built release binary or run it via the official install process in a container/VM.

Detailed instructions for **developers** who are building, modifying, and testing the source code locally (Rust, `make restart`, ports for Delta Chat desktop, etc.) live in the developer documentation:

→ **[Local Development Workflow](../15-development-workflow.md)**

That guide covers the full edit → build → test loop used by people working on the madmail-v2 code.

## Getting a Pre-built Binary (Releases)

To obtain a ready-to-use binary without compiling:

1. Go to the releases page:  
   **https://github.com/themadorg/madmail/releases**

2. Download the latest release for your architecture. Releases ship several Linux variants and a Windows installer:

   | Asset | Use when |
   |-------|----------|
   | `madmail-linux-amd64` / `.tar.gz` | Debian 13, Ubuntu 24.04, Ubuntu 26.04, and AlmaLinux 10 |
   | `madmail-linux-amd64-legacy` / `.tar.gz` | Debian 12, Ubuntu 22.04, and Rocky Linux 9 (`GLIBC_2.38` not found) |
   | `madmail-linux-amd64-musl` / `.tar.gz` | musl alternative |
   | arm64 equivalents (`…-arm64…`, `…-legacy…`, `…-musl…`) | Same matrix for arm64 |
   | `madmail-windows-amd64-setup.exe` | Windows 10 and 11 (x64). Iroh is not available on Windows. The stable installer has no admin web panel for now; prerelease `Madmail TESTING` installers differ ([details](../../guide/install.md#supported-operating-systems)) |

   Example with `wget` (default amd64):

   ```bash
   wget https://github.com/themadorg/madmail/releases/download/vX.Y.Z/madmail-linux-amd64
   chmod +x madmail-linux-amd64
   sudo mv madmail-linux-amd64 /usr/local/bin/madmail
   ```

   The binaries in the official releases are the same ones produced by this project. Pick the variant that runs on your host and **keep using that same variant** for later updates.

## Secure Upgrades with `madmail upgrade`

Once you have `madmail` installed, future updates can be done securely with the built-in upgrade command:

```bash
# Use the same variant you installed (default / legacy / musl)
sudo madmail upgrade https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64.tar.gz
# older glibc hosts:
# sudo madmail upgrade https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64-legacy.tar.gz
```

### How it works

- If you give it a local file or a download URL, `madmail upgrade`:
  1. Downloads the new binary (if a URL was provided).
  2. If the URL is a `.tar.gz` / `.tgz` release archive, extracts the binary first.
  3. **Verifies the digital signature** (Ed25519) that is appended to the release binary.
  4. By default, if the signature is invalid or missing, the upgrade is **aborted** — the binary is never installed. This protects against compromised or tampered releases.
  5. **Host preflight:** runs the new binary (`version`) before touching the live install. Wrong-variant / glibc mismatches abort safely (service stays up).
  6. Copies the current binary to `madmail.prev` next to the install path.
  7. Stops the `madmail.service` (and iroh-relay if present).
  8. Atomically replaces the running binary; on post-install smoke failure, restores `*.prev` and restarts.
  9. May prompt to convert custom `www_dir` Go templates to Minijinja and fix legacy `/qr?data=` QR (`html-migrate`).
  10. Restarts the service(s).

To install a trusted local build without a valid release signature, run `sudo madmail update --approve-unverified ./madmail`. The update starts with `WARNING: SIGNATURE UNVERIFIED` and runs the normal host checks before replacing the binary. Downloads and `latest` require a valid signature.

The same signed binaries and `.tar.gz` assets from https://github.com/themadorg/madmail/releases can be used with `madmail upgrade`.

## Option 1: Public Server on a Real IP

This path installs a full production setup (systemd service, user, directories, and certificate).

See the dedicated short guide:

**[Install on a Public IP with Let’s Encrypt](../../install-simple-ip-acme.md)**

It boils down to (run as root):

```bash
madmail install --simple --ip YOUR.PUBLIC.IP.ADDRESS \
  --auto-ip-cert \
  --acme-email you@yourdomain.com
```

This command:
- Creates the system user and directories
- Generates a strong admin token
- Obtains a browser-trusted certificate (even though you only have an IP, no DNS name)
- Writes a basic config
- Sets up the systemd service

After installation, run `sudo systemctl enable --now madmail`. Once the service
is running and the firewall permits access, your server is reachable on the normal mail ports and you can connect with Delta Chat using your IP address or a domain that points to it.

## Option 2: Using the Admin Web Interface

In normal installations and official releases, the Admin Web Interface is already included in the `madmail` binary.

After you have a running server:

1. Open `https://your-server/admin/` (or the path you configured).

2. Log in with the token from the `admin_token` file (or the one shown during `madmail install`).

You can enable, disable, or change the path of the admin web interface using CLI commands (see the [Admin & CLI guide](./07-admin-and-cli.md)).

From the web interface you can:
- Open or close registration
- Create registration tokens (for invite-only)
- Ban users
- View federation health
- Change quotas and limits
- Manage the server without typing commands

## First Things Most Operators Do

After the server is running:

1. Decide whether new users can register freely (`registration open` or closed).
2. If you want some control, create a few registration tokens.
3. Set a reasonable default storage quota.
4. Make sure you have a backup strategy for the `state_dir` (the database + the `mail/` folder).
5. (Optional but nice) Point a domain name at the server and update the config.

## Where the Server Stores Its Data (Default Locations)

By default, almost everything lives under a single **state directory**. This makes backups and management straightforward.

### Default State Directory

- **On production servers**: `/var/lib/madmail`
- **Legacy installs** (older madmail/maddy setups): `/var/lib/maddy`
- **Local development/testing**: `./data` (relative to where you run the binary)

You can override this with `--state-dir` on the command line or the `state_dir` setting in the config file.

### Folder Structure Inside the State Directory

```
state_dir/
├── admin_token                  # 64-character admin API token (file permissions 0600)
├── chatmail.db                  # Main SQLite database when using the default driver (settings, accounts, quotas, …)
├── credentials.db               # Legacy / install default SQLite file (`auth.pass_table` `dsn`)
├── mail/                        # All user mailboxes in Maildir format
│   ├── alice@example.com/
│   │   └── Maildir/
│   │       ├── cur/             # Messages with flags
│   │       ├── new/             # Newly delivered messages
│   │       └── tmp/
│   └── bob@example.com/
│       └── folders/
│           └── DeltaChat/
│               └── Maildir/     # Most Delta Chat history lives here
├── remote_queue/                # Persistent storage for the outbound delivery retry queue
├── certs/                       # TLS certificates and keys (when using file-based TLS)
│   ├── fullchain.pem
│   └── privkey.pem
└── autocert/                    # Let's Encrypt / ACME account keys and state
```

### Other Important Locations (Outside the State Dir)

- **Main configuration**: Usually `/etc/madmail/madmail.conf` (or `chatmail.toml`)
- **Logs**: Typically viewed with `journalctl -u madmail` (systemd). Some setups also log to a file.
- **Systemd unit**: `madmail.service`

### Why This Layout?

- One directory (`state_dir`) to back up gives you the database + every user's mail.
- Mail storage uses standard Maildir, so it is easy to inspect, migrate, or debug with normal Unix tools.
- Delta Chat stores the majority of chat history inside each user's `folders/DeltaChat/Maildir/` folder.
- The admin token lives as a separate file (never inside the database) for security reasons.

### Backups

The simplest reliable backup is a snapshot or copy of the entire `state_dir` (ideally while the service is stopped, or using proper tools that handle SQLite WAL files correctly). If the application database is **PostgreSQL**, back that up separately — see [PostgreSQL as the application database](./18-postgres.md). `madmail install` always writes SQLite. To copy an existing SQLite application database into Postgres, use `madmail db sqlite-to-postgres` (same guide).

### Windows upgrade compatibility

Different historical Windows builds embedded SQLite migrations with LF or CRLF
line endings. Builds containing the #255 compatibility fix recognize both exact
historical checksum sets without changing your database's migration records.
Keep a complete stopped-service backup before an upgrade, including any SQLite
`-wal` files and the Maildir tree.

If startup still reports an unrecognized migration checksum, preserve the
backup and use a verified compatible binary while investigating. Do not delete
the database, run `make reset-db` on a production installation, or overwrite
arbitrary checksums to force startup. When downgrading to a build without this
compatibility fix, retain a matching pre-upgrade backup; that older build may
not recognize the database's line-ending variant.

## Self-Serving Binary and Documentation

Every chatmail server can serve its own current binary at the `/madmail` path:

```
https://your-server.example.com/madmail
```

This is very useful for bootstrapping other servers.

**Recommended practice:**

- For your **first** server, download the binary from the official GitHub releases (https://github.com/themadorg/madmail/releases). This gives you a known-good, properly signed starting point.

- After you have at least one trusted server running, you can download binaries from other chatmail servers using the `/madmail` path. This is safe because official releases are digitally signed. When you later run `madmail upgrade` with a binary from another server (or a URL), it will verify the signature before installing.

Every server also serves a full set of documentation directly at:

```
https://your-server.example.com/docs/
```

This includes multi-language guides for users and operators. The documentation is always available from the server itself, even in restricted network environments.



## Downloading the Binary Directly From Any Server

Every chatmail server can serve its own binary at the path `/madmail`.

Example:

```
https://your-server.example.com/madmail
```

This can simplify bootstrapping or updating other servers.

**Best practice for initial installation:**

For the very first server you set up, it is recommended to download the binary from the official GitHub releases:

→ https://github.com/themadorg/madmail/releases

This ensures you start with a known-good, properly signed release.

**After the first server is running:**

You can download the binary from any other trusted chatmail server (including your own) using the `/madmail` path.

This works safely because **official binaries are digitally signed**. When you later run:

```bash
madmail upgrade /path/to/downloaded/binary
# or
madmail upgrade https://another-server.com/madmail
```

the `madmail upgrade` command will verify the signature before installing the new binary. If the signature is invalid or missing, the upgrade is aborted.

This allows you to bootstrap an entire network of servers even in restricted environments, as long as you have at least one trusted starting point.

## Built-in Documentation on Every Server

Every running chatmail server also serves its own documentation at:

```
https://your-server.example.com/docs/
```

This documentation is available in multiple languages and includes practical guides for users and operators, including a guide on customizing the web interface and HTML pages.

This helps when setting up a new server or helping users — they can read documentation from the server itself without external internet access.

## Customizing the Web Interface and HTML Pages

If you want to change the look of the public site, registration page, documentation, or other HTML pages served by the server, see:

**[Customizing the HTML Pages](./17-customizing-html-pages.md)**

This covers how to set a custom `www_dir`, what you can override, and security considerations.

## Choosing the Right Deployment Type (IP vs Domain + Certificates)

Most people setting up a real server ask: "Should I use my IP address or a domain name? Do I need a proper certificate?"

See the dedicated guide that explains all four common combinations:

**[IP-only vs Domain, With or Without Certificates](./11-deployment-ip-domain-certs.md)**

It also links to the exact `madmail install` commands for each case.

## Getting Help When Something Goes Wrong

- `make logs` is your first stop.
- The [Troubleshooting guide](./10-troubleshooting.md) covers the most common issues.
- The admin interface has a status section that shows what listeners are actually running.

## Next Steps

- Learn how accounts and registration actually work: [Accounts & Registration](./03-accounts-and-registration.md)
- Understand the privacy model: [Privacy & Security](./04-privacy-and-security.md)
- See how to manage the server day-to-day: [Admin & CLI](./07-admin-and-cli.md)

You now have a working chatmail server. Most people are surprised by how little ongoing work it requires.

## Multiple addresses on one server

After installation, set the server addresses in `/etc/madmail/madmail.conf`:

```conf
$(primary_domain) = b.com c.com 1.1.1.1
$(local_domains) = $(primary_domain)
```

Keep `jit_domain $(primary_domain)` in `auth.pass_table`, or omit `jit_domain`
to use the complete primary-domain list. Restart the service after editing.
Point both DNS names to the server and provide TLS certificates covering the
addresses used. Opening each address generates accounts with that email domain;
IPv4 accounts use brackets, for example `user@[1.1.1.1]`. Each full email address
has its own mailbox. The first domain is the default for an unlisted browser
host and remains the canonical server identity.

### Stop JIT registration on selected domains

Keep every address in the server domain list so existing accounts still receive
mail, and narrow `jit_domain` to the domains that may create new accounts:

```conf
$(primary_domain) = b.com c.com 1.1.1.1
auth.pass_table local_authdb {
    auto_create yes
    jit_domain c.com
    table sql_table {
        driver sqlite3
        dsn credentials.db
        table_name passwords
    }
}
```

After restarting the service, new JIT accounts may use `@c.com` only. Existing
accounts at `@b.com` and `@[1.1.1.1]` still log in with their existing passwords.
Multiple allowed JIT domains can be separated by spaces or commas. Do not remove
a retired domain from the server's local domain list while its accounts still
need to receive mail.

`jit_domain` controls first-login creation through IMAP/SMTP. Public `/new`
registration has its own registration/token policy; narrowing `jit_domain`
does not disable that endpoint. Explicit CLI creation is an admin operation
and remains available on retired JIT domains.

For a complete domain-management recipe, including selective JIT retirement and
CLI provisioning, see [English](../../guide/recipes/server-domains_en.md) /
[فارسی](../../guide/recipes/server-domains_fa.md).
