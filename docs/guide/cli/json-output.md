# JSON output (`--json`)

Every `madmail` subcommand accepts a global **`--json`** flag. In JSON mode:

- **Stdout** normally receives a single JSON object (success envelope or legacy bare JSON — see below). **Exception:** [`install`](#install) prints progress before its final JSON envelope.
- **Stderr** receives `{"ok":false,"error":"..."}` on failure.
- Commands normally suppress decorative output; `install` retains human progress output.
- Confirmation prompts still apply unless you pass `-y` / `--yes`.

```bash
madmail --json accounts status
madmail accounts status --json   # same — flag is global
```

Also on [global flags](global-flags.md).

---

## Success envelope

Most commands wrap results like this:

```json
{
  "ok": true,
  "command": "accounts status",
  "data": { }
}
```

Mutating commands often add a human-readable summary:

```json
{
  "ok": true,
  "command": "accounts create",
  "message": "Created account: alice@example.org",
  "data": {
    "username": "alice@example.org"
  }
}
```

Cancelled confirmations (`aborted`):

```json
{
  "ok": true,
  "command": "accounts delete",
  "message": "aborted",
  "data": {}
}
```

---

## Error envelope

Written to **stderr**; process exits with code `1`:

```json
{
  "ok": false,
  "error": "account already exists: bob@example.org"
}
```

---

## Exceptions

| Case | Behavior |
|------|----------|
| `create-user --json-only` (no `--json`) | Legacy bare JSON: `{"dclogin":"..."}` — no envelope |
| `create-user --json` or `accounts create-random --json` | Standard envelope with `username`, `password`, `email`, `dclogin` in `data` |
| `admin-token --raw` (no `--json`) | Raw token only on stdout |
| `admin-token --json` | Envelope with `token` and `api_url` (no QR) |
| `accounts export` | Writes JSON array to stdout (file or pipe) — same format with or without `--json` on the export file content; envelope not used for file body |
| Not-implemented commands | Error envelope |

---

## Server lifecycle

### `run`

Not applicable — server mode does not use ctl JSON output.

### `version`

```json
{
  "ok": true,
  "command": "version",
  "data": {
    "name": "madmail-v2",
    "version": "0.1.0"
  }
}
```

### `status`

```json
{
  "ok": true,
  "command": "status",
  "data": {
    "services": [
      { "name": "IMAP", "connections": 3, "unique_ips": 2 },
      { "name": "TURN", "connections": 0, "unique_ips": 0 },
      { "name": "Shadowsocks", "connections": 1, "unique_ips": 1 }
    ],
    "registered_users": 42,
    "ports": [
      {
        "port": "993",
        "proto": "tcp",
        "label": "IMAP TLS",
        "service": "IMAP",
        "connections": 3,
        "unique_ips": 2
      }
    ],
    "server_tracker": {
      "boot_time": 1718123456,
      "uptime_seconds": 86400,
      "unique_conn_ips": 15,
      "unique_domains": 8,
      "unique_ip_servers": 4
    }
  }
}
```

`ports` and `server_tracker` are omitted when unavailable. Use `--details` to include `ports`.

### `monitor`

`monitor status`, `monitor enable`, and `monitor disable` return `enabled`,
`listen` (null when disabled), `authentication_required`, `username`, `changed`, and `restart_required` in `data`.
`enabled` reflects saved configuration. `restart_required` is true when the
command changed the configuration; apply changes by restarting the server.
A false value does not establish that the running server matches the saved configuration.

```json
{
  "ok": true,
  "command": "monitor",
  "data": {
    "enabled": false,
    "listen": null,
    "authentication_required": false,
    "username": "metrics",
    "changed": false,
    "restart_required": false
  }
}
```


One envelope per sample (newline-delimited when `--count` is not 1):

```json
{
  "ok": true,
  "command": "monitor",
  "data": {
    "conns": { "imap": 4.0, "smtp": 2.0, "submission": 0.0, "total": 6.0 },
    "messages_per_second": 19.88,
    "aborted_per_second": 0.0,
    "completed_total": 180.0,
    "aborted_total": 5.0,
    "queue_length": 3.0
  }
}
```

`messages_per_second` and `aborted_per_second` are `null` on the first sample, which has no previous sample to measure against. Metrics missing from the scrape read as `0`.

### `reload`

```json
{
  "ok": true,
  "command": "reload",
  "data": {
    "api_url": "https://mail.example.org/api/admin",
    "reloaded": true
  }
}
```

### `upgrade` / `update`

```json
{
  "ok": true,
  "command": "upgrade",
  "data": {}
}
```

`upgrade` and `update` keep this envelope. Legacy path changes are reported on stderr. `--json` switches a leftover `maddy` service without asking. The question is only shown on a terminal.

When a local update succeeds with explicit approval after failed signature verification, `data` is `{"signature_ok": false}` and `WARNING: SIGNATURE UNVERIFIED` goes to stderr.

### `legacy-migrate`

```json
{
  "ok": true,
  "command": "legacy-migrate",
  "message": "Legacy maddy service now runs the active madmail binary",
  "data": {
    "changed": true,
    "already_canonical": false,
    "stable": "/usr/local/bin/madmail",
    "services": ["maddy.service"],
    "retargeted": ["/usr/local/bin/maddy"],
    "running": [
      {
        "service": "maddy.service",
        "exe": "/opt/madmail/versions/2.44.1/madmail"
      }
    ],
    "backups": ["/usr/local/bin/maddy.pre-migrate"]
  }
}
```

| Field | Meaning |
|-------|---------|
| `changed` | A unit or command path was rewritten |
| `already_canonical` | The unit and `maddy` command already used `stable` |
| `stable` | Active `madmail` path |
| `services` | Madmail units considered |
| `retargeted` | Command paths pointed at `stable` |
| `running` | `service` and the resolved `/proc/<pid>/exe` after restart |
| `backups` | Regular files saved next to a replaced `maddy` command (`*.pre-migrate`) |

When the layout was already canonical, `changed` is `false`, `already_canonical` is `true`, and `message` is `Legacy maddy layout already uses the active madmail binary`.

### `install`

Use `madmail --json install ...` with a valid install or repair invocation.
Human progress precedes the final JSON envelope; parse the envelope rather than
passing the entire stdout stream to a JSON parser. Always check the exit status.
The `data` fields depend on the selected operation:

| Operation | Fields in `data` |
|-----------|------------------|
| Full-install dry-run | `dry_run`, `system_install`, `create_service_user`, `install_binary`, `install_systemd` |
| Completed full install | `installed`, `primary_domain`, `paths_explicit`, `config`, `state_dir`, `system_install`, `service_installed`, `service_started`, `firewall_applied`, `man_page`, `completions` |
| Completed certificate-only | `cert_only`, `primary_domain`, `tls_mode`, `cert_path`, `key_path` |
| Repair, including dry-run | `mode`, `dry_run`, `system_install`, `create_service_user`, `apply_permissions`, `install_binary`, `install_systemd`, `service_installed`, `service_started` |

A full-install `--dry-run` reports the planned actions without changing the host:

```json
{
  "ok": true,
  "command": "install",
  "data": {
    "dry_run": true,
    "system_install": true,
    "create_service_user": true,
    "install_binary": true,
    "install_systemd": true
  }
}
```

`create_service_user` is false with `--skip-user`; `install_systemd` is false with
`--skip-systemd`; `install_binary` and `install_systemd` are false with `--cert-only`.
All three are false for a local install (`system_install: false`).

A completed install:

```json
{
  "ok": true,
  "command": "install",
  "data": {
    "installed": true,
    "primary_domain": "[203.0.113.50]",
    "paths_explicit": false,
    "config": "/etc/madmail/madmail.conf",
    "state_dir": "/var/lib/madmail",
    "system_install": true,
    "service_installed": true,
    "service_started": false,
    "firewall_applied": false,
    "man_page": "/usr/share/man/man1/madmail.1",
    "completions": {
      "bash": "/usr/share/bash-completion/completions/madmail",
      "zsh": "/usr/share/zsh/site-functions/_madmail",
      "fish": "/usr/share/fish/vendor_completions.d/madmail.fish"
    }
  }
}
```

`config` is the config path (not `config_path`). On Unix, `service_installed: true`
means the systemd unit was written and `systemctl daemon-reload` ran; the service is
not enabled or started (run `systemctl enable --now`), so `service_started` remains
false. On Windows they report `--install-service` / `--start-service`.
`man_page` and `completions` are `null` for a local install.
`--cert-only` returns `cert_only`, `primary_domain`, `tls_mode`, `cert_path` and `key_path`.

Repair preview example:

```bash
madmail --json install --systemd-only --dry-run
```

Final envelope:

```json
{
  "ok": true,
  "command": "install",
  "data": {
    "mode": "systemd-only",
    "dry_run": true,
    "system_install": true,
    "create_service_user": false,
    "apply_permissions": false,
    "install_binary": false,
    "install_systemd": true,
    "service_installed": false,
    "service_started": false
  }
}
```

The `install_*`, `create_service_user` and `apply_permissions` fields describe
selected actions, including during preview. `service_installed` is false in repair
dry-runs and true only after successful unit repair. User-only uses `mode: "user-only"`,
selects account/permission actions and leaves systemd actions false. See
[installer semantics](install.md#preview-and-json-output).

### `uninstall`

On Unix, a dry-run or completed uninstall returns its flags and the paths it left
in place (`left_in_place`). The list holds the paths kept from the removal steps
that run: config paths are listed unless `--keep-config` is given, and state paths
unless `--keep-data` is given. A path that a removal step left in place because a
directory on its way failed the trust check, or because its removal failed, is
always listed. It is empty when nothing was kept. Each entry has `path`, the
path itself for scripts (JSON escapes control characters below U+0020, such as
`\n`; bytes that are not UTF-8 become U+FFFD), `path_shown`, the same path
escaped as in the human output for display (control characters (C0, DEL and
C1 such as U+009B), bidirectional marks and overrides (such as U+202E),
U+FEFF, line and paragraph separators and the backslash are written as visible
escapes such as `\n`, `\x7f`, `\u{009b}` or `\\`, and bytes that are not
UTF-8 as `\xNN`), and `reason`, in which paths are escaped the same way. Do
not print `path` to a terminal as it is: it can hold control characters. See
[what is removed](uninstall.md#what-is-removed) and
[the reasons](uninstall.md#reasons-for-paths-left-in-place). This is the result
after an install with `--config-dir /usr/local/etc`:

```json
{
  "ok": true,
  "command": "uninstall",
  "message": "Uninstallation completed successfully",
  "data": {
    "uninstalled": true,
    "binary": "madmail",
    "dry_run": false,
    "keep_data": false,
    "left_in_place": [
      {
        "path": "/usr/local/etc",
        "path_shown": "/usr/local/etc",
        "reason": "well-known system directory; only madmail.conf is removed"
      },
      {
        "path": "/usr/local/etc/certs/fullchain.pem",
        "path_shown": "/usr/local/etc/certs/fullchain.pem",
        "reason": "TLS file in a shared directory; install may not have created it, remove it yourself if it did"
      },
      {
        "path": "/usr/local/etc/certs/privkey.pem",
        "path_shown": "/usr/local/etc/certs/privkey.pem",
        "reason": "TLS file in a shared directory; install may not have created it, remove it yourself if it did"
      }
    ]
  }
}
```

When nothing to uninstall (Unix):

```json
{
  "ok": true,
  "command": "uninstall",
  "data": {
    "found": false
  }
}
```

On Windows the result has no `left_in_place` and no `found`: a dry run returns
`uninstalled`, `dry_run` and `keep_data`, and a completed uninstall returns
`uninstalled`, `binary`, `dry_run`, `keep_data` and `"platform": "windows"`.

---

## Admin & access

### `admin-token`

```json
{
  "ok": true,
  "command": "admin-token",
  "data": {
    "token": "abc123…",
    "api_url": "https://mail.example.org/api/admin"
  }
}
```

### `admin-api path`

```json
{
  "ok": true,
  "command": "admin-api path",
  "data": {
    "path": "/api/admin",
    "api_url": "https://your-server/api/admin"
  }
}
```

A set or reset uses the same `command` and adds `message`. `data.reset` is `true` after `--reset`. `data.applied` is true only when a remount was accepted. `data.restart_required` is the opposite. `data.diagnostic` is optional and is present when a candidate refused the remount; the command still exits 0 and keeps the saved path.

### `admin-web status`

```json
{
  "ok": true,
  "command": "admin-web status",
  "data": {
    "enabled": true,
    "path": "/admin"
  }
}
```

### `admin-web enable` / `disable` / `path`

```json
{
  "ok": true,
  "command": "admin-web enable",
  "message": "Admin web dashboard enabled",
  "data": {
    "enabled": true
  }
}
```

### `certificate status`

```json
{
  "ok": true,
  "command": "certificate status",
  "data": {
    "tls_management": "autocert (Let's Encrypt, auto-managed)",
    "domain": "mail.example.org",
    "cert_path": "/var/lib/madmail/certs/fullchain.pem",
    "cert_type": "Let's Encrypt (auto-managed)",
    "issuer": "C=US, O=Let's Encrypt, CN=R11",
    "subject": "CN=mail.example.org",
    "sans": ["mail.example.org"],
    "not_before": "Aug  1 00:00:00 2026 GMT",
    "not_after": "Oct 30 00:00:00 2026 GMT",
    "days_remaining": 66,
    "key_algorithm": "ecdsa-p256",
    "status": "valid"
  }
}
```

### `certificate get` / `regenerate`

```json
{
  "ok": true,
  "command": "certificate get",
  "message": "Certificate issued",
  "data": {
    "domain": "mail.example.org",
    "action": "issued"
  }
}
```

### `certificate autocert status` / `enable`

```json
{
  "ok": true,
  "command": "certificate autocert status",
  "data": {
    "enabled": true,
    "email": "admin@example.org"
  }
}
```

---

## Accounts & registration

### accounts status

```json
{
  "ok": true,
  "command": "accounts status",
  "data": {
    "login_count": 12,
    "registration_open": false,
    "token_required": true,
    "jit_enabled": true,
    "password_signup": false,
    "blocklisted": 2,
    "mail_directories": 12,
    "state_dir": "/var/lib/madmail",
    "database": "/var/lib/madmail/credentials.db"
  }
}
```

### `accounts info`

```json
{
  "ok": true,
  "command": "accounts info",
  "data": {
    "username": "alice@example.org",
    "credentials": true,
    "blocklisted": false,
    "block_reason": null,
    "created_at": 1718000000,
    "first_login_at": 1718001000,
    "last_login_at": 1718100000,
    "maildir_present": true,
    "maildir_path": "/var/lib/madmail/mail/a/alice@example.org"
  }
}
```

### `accounts create`

```json
{
  "ok": true,
  "command": "accounts create",
  "message": "Created account: alice@example.org",
  "data": {
    "username": "alice@example.org"
  }
}
```

### `accounts create-random` / `create-user`

```json
{
  "ok": true,
  "command": "create-user",
  "data": {
    "username": "x7k2m9p4q1w8",
    "password": "…",
    "email": "x7k2m9p4q1w8@example.org",
    "dclogin": "dclogin:x7k2m9p4q1w8@example.org/?p=…&…"
  }
}
```

### `accounts delete` / `ban` / `delete` (top-level)

```json
{
  "ok": true,
  "command": "accounts delete",
  "message": "Deleted and blocklisted: alice@example.org",
  "data": {
    "username": "alice@example.org",
    "reason": "account deleted via CLI"
  }
}
```

### `accounts unban`

```json
{
  "ok": true,
  "command": "accounts unban",
  "message": "Unbanned: alice@example.org",
  "data": {
    "username": "alice@example.org"
  }
}
```

### `accounts ban-list` / `ban-list` / `blocklist list`

```json
{
  "ok": true,
  "command": "accounts ban-list",
  "data": {
    "entries": [
      {
        "username": "spammer@example.org",
        "reason": "spam",
        "blocked_at": "2026-06-01T10:00:00Z"
      }
    ]
  }
}
```

Empty list: `"entries": []`

### `blocklist add` / `remove`

```json
{
  "ok": true,
  "command": "blocklist add",
  "message": "Blocked: bad@example.org (spam)",
  "data": {
    "username": "bad@example.org",
    "reason": "spam"
  }
}
```

### `accounts export`

With `-o file`: file contains JSON array (unchanged). Without `-o` and `--json`:

```json
{
  "ok": true,
  "command": "accounts export",
  "data": {
    "users": [
      { "username": "alice@example.org", "hash": "…" }
    ]
  }
}
```

### `accounts import` / `delete-all`

```json
{
  "ok": true,
  "command": "accounts import",
  "message": "Imported 5 account(s)",
  "data": {
    "imported": 5,
    "skipped": 0
  }
}
```

### `registration status`

```json
{
  "ok": true,
  "command": "registration status",
  "data": {
    "open": false
  }
}
```

### `registration open` / `close`

```json
{
  "ok": true,
  "command": "registration open",
  "message": "Registration is now OPEN",
  "data": {
    "open": true
  }
}
```

### `registration-tokens list`

```json
{
  "ok": true,
  "command": "registration-tokens list",
  "data": {
    "tokens": [
      {
        "token": "abc123",
        "max_uses": 5,
        "uses": 2,
        "comment": "Team invite",
        "expires_at": "2026-06-15T00:00:00Z",
        "created_at": "2026-06-01T00:00:00Z"
      }
    ]
  }
}
```

### `registration-tokens create`

```json
{
  "ok": true,
  "command": "registration-tokens create",
  "message": "Token created",
  "data": {
    "token": "abc123",
    "max_uses": 5,
    "expires_at": "2026-06-15T00:00:00Z"
  }
}
```

### `registration-tokens status`

```json
{
  "ok": true,
  "command": "registration-tokens status",
  "data": {
    "token": "abc123",
    "max_uses": 5,
    "uses": 2,
    "remaining": 3,
    "comment": "Team invite",
    "expires_at": "2026-06-15T00:00:00Z",
    "expired": false
  }
}
```

---

## Policy & delivery

### `openrelay status`

```json
{
  "ok": true,
  "command": "openrelay status",
  "data": {
    "allowed": false,
    "file_default": false,
    "db_override": null,
    "protected_by": null,
    "reload_required": false
  }
}
```

`db_override` is the stored `__ALLOW_INBOUND_REMOTE_RCPT__` row (`true` / `false`), or `null` when no row exists. `protected_by` names the explicit source (for example `CHATMAIL_ALLOW_INBOUND_REMOTE_RCPT` or a `settings { }` entry) that controls the value, or is `null`; a protected value wins over the row.

### `openrelay enable` / `disable`

```json
{
  "ok": true,
  "command": "openrelay enable",
  "message": "Inbound remote RCPT enabled",
  "data": {
    "allowed": true,
    "reload_required": true
  }
}
```

### `dkim show`

```json
{
  "ok": true,
  "command": "dkim show",
  "data": {
    "selector": "default",
    "domain": "example.org",
    "dns_name": "default._domainkey",
    "dns_fqdn": "default._domainkey.example.org",
    "private_key_path": "/var/lib/madmail/dkim/default.private",
    "txt_path": "/var/lib/madmail/dkim/default.txt",
    "txt": "v=DKIM1; k=rsa; p=MIIBIjANBgkqh…",
    "key_present": true,
    "generated": false,
    "publishable": true
  }
}
```

`generated` is `true` when this invocation created the key. IP-literal mail domains return `publishable: false`, `txt: null`, and a `reason` string (no key is written).

### `dkim check`

```json
{
  "ok": true,
  "command": "dkim check",
  "data": {
    "selector": "default",
    "domain": "example.org",
    "dns_name": "default._domainkey",
    "dns_fqdn": "default._domainkey.example.org",
    "expected_txt": "v=DKIM1; k=rsa; p=MIIBIjANBgkqh…",
    "dns_txt": ["v=DKIM1; k=rsa; p=MIIBIjANBgkqh…"],
    "matched": true,
    "checked": true
  }
}
```

`checked` is `false` (no DNS query) for IP-literal domains or when no local key exists; then `reason` is set. Does not create a key. On mismatch `dns_txt` may be empty. Lookup failures add `lookup_error`. `--json` still prints this envelope (`ok: true`) and exits 1 when `checked && !matched` (or `lookup_error` is set).

### `dkim status`

```json
{
  "ok": true,
  "command": "dkim status",
  "data": {
    "selector": "default",
    "domain": "example.org",
    "dns_name": "default._domainkey",
    "dns_fqdn": "default._domainkey.example.org",
    "private_key_path": "/var/lib/madmail/dkim/default.private",
    "txt_path": "/var/lib/madmail/dkim/default.txt",
    "txt": "v=DKIM1; k=rsa; p=MIIBIjANBgkqh…",
    "key_present": true,
    "generated": false,
    "publishable": true,
    "dns_checked": true,
    "dns_matched": true,
    "dns_txt": ["v=DKIM1; k=rsa; p=MIIBIjANBgkqh…"]
  }
}
```

Does not create a key (`generated` is always `false`). Missing key or IP-literal domain: `dns_checked: false` and a `reason` string. Always HTTP/CLI success; `dns_matched` reports the DNS result.

### `federation list`

```json
{
  "ok": true,
  "command": "federation list",
  "data": {
    "policy": "ACCEPT",
    "rules": [
      { "domain": "evil.net", "action": "block" }
    ]
  }
}
```

### `federation status`

```json
{
  "ok": true,
  "command": "federation status",
  "data": {
    "traffic": [
      {
        "domain": "partner.org",
        "sent": 120,
        "failed": 2,
        "latency_ms": 450
      }
    ]
  }
}
```

### `federation failures`

```json
{
  "ok": true,
  "command": "federation failures",
  "data": {
    "since": 1799913600,
    "domain": null,
    "failures": [
      {
        "domain": "partner.org",
        "reason": "expired",
        "count": 3,
        "last_hour": 1799996400
      }
    ],
    "total": 3
  }
}
```

`since` and `last_hour` are unix seconds at the start of an hour. `domain` is the `--domain` filter, or `null`. `failures` is ordered by `count`, highest first. Reason codes are listed in [`federation failures`](federation-failures.md#reasons).

### `federation transport status`

```json
{
  "ok": true,
  "command": "federation transport status",
  "data": {
    "https": "allow",
    "http": "block",
    "smtp": "allow",
    "overrides": [
      { "domain": "evil.test", "smtp": "block" }
    ]
  }
}
```

`allow` and `block` are the only stored global modes. A missing key is reported as `allow`. `overrides` lists every destination domain with an explicit per-transport mode, even one equal to the current global mode. A transport omitted inside an override inherits the global mode. `overrides` is an empty array when every domain inherits.

`madmail federation transport status evil.test --json` reports the effective mode for that destination:

```json
{
  "ok": true,
  "command": "federation transport status",
  "data": {
    "domain": "evil.test",
    "https": "allow",
    "http": "block",
    "smtp": "block",
    "override": { "smtp": "block" }
  }
}
```

`https`, `http`, and `smtp` are the modes delivery will use: the explicit override where there is one, the global mode otherwise. Here `http` is `block` because the global mode in the example above blocks it. `override` contains only the explicit per-domain values.

### `federation transport set`

```json
{
  "ok": true,
  "command": "federation transport set",
  "message": "Outbound HTTP blocked",
  "data": {
    "transport": "http",
    "mode": "block",
    "reload_required": true
  }
}
```

With `--domain`, `data` also includes the normalized `domain`. `mode` is `allow`, `block`, or `inherit`.

`reload_required` means a running server needs `madmail reload` before the worker sees the CLI change.

### `federation policy` / `block` / `allow` / `remove` / `flush`

```json
{
  "ok": true,
  "command": "federation block",
  "message": "Success: 'evil.net' added to rules.",
  "data": {
    "domain": "evil.net",
    "action": "block",
    "total": 3
  }
}
```

### `federation dismiss-list`

```json
{
  "ok": true,
  "command": "federation dismiss-list",
  "data": {
    "domains": [
      { "domain": "newsletter.example", "added": "2026-06-01" }
    ],
    "total": 1
  }
}
```

### `db sqlite-to-postgres`

```json
{
  "ok": true,
  "command": "db sqlite-to-postgres",
  "data": {
    "sqlite_path": "/var/lib/madmail/credentials.db",
    "dry_run": true,
    "force": false,
    "tables": [
      { "table": "settings", "source_table": "settings", "sqlite_rows": 12, "copied": 0, "skipped": false },
      { "table": "quotas", "source_table": "quota", "sqlite_rows": 3, "copied": 0, "skipped": false },
      { "table": "passwords", "source_table": "passwords", "sqlite_rows": 3, "copied": 0, "skipped": false }
    ]
  }
}
```

After a real copy, `dry_run` is false and `copied` matches `sqlite_rows` for tables that existed.

`source_table` is the SQLite table actually read. It differs from `table` only for
legacy Madmail (Go) databases, which keep account records in singular `quota` while
madmail-v2 writes `quotas`.

### `queue status`

```json
{
  "ok": true,
  "command": "queue status",
  "data": {
    "path": "/var/lib/madmail/remote_queue",
    "count": 0,
    "max_tries": 3,
    "max_parallelism": 16,
    "initial_retry_secs": 60,
    "retry_time_scale": 1.25,
    "max_delivery_secs": 600,
    "post_init_delay_secs": 10
  }
}
```

### `queue list`

```json
{
  "ok": true,
  "command": "queue list",
  "data": {
    "path": "/var/lib/madmail/remote_queue",
    "count": 1,
    "entries": [
      {
        "id": "6869e998-f3e1-4d4f-8de2-2dd525eed4ab",
        "mail_from": "a@example.org",
        "rcpt_to": "b@peer.test",
        "tries_count": 1,
        "queued_at_unix": 1700000000,
        "last_attempt_unix": 1700000060,
        "next_attempt_unix": 1700000120,
        "last_error": "connection refused"
      }
    ]
  }
}
```

### `queue show`

```json
{
  "ok": true,
  "command": "queue show",
  "data": {
    "id": "6869e998-f3e1-4d4f-8de2-2dd525eed4ab",
    "mail_from": "a@example.org",
    "rcpt_to": "b@peer.test",
    "tries_count": 1,
    "queued_at_unix": 1700000000,
    "last_attempt_unix": 1700000060,
    "next_attempt_unix": 1700000120,
    "last_error": "connection refused",
    "body_bytes": 4096,
    "path": "/var/lib/madmail/remote_queue"
  }
}
```

### `queue remove`

```json
{
  "ok": true,
  "command": "queue remove",
  "message": "Removed queue entry 6869e998-f3e1-4d4f-8de2-2dd525eed4ab",
  "data": {
    "id": "6869e998-f3e1-4d4f-8de2-2dd525eed4ab",
    "mail_from": "a@example.org",
    "rcpt_to": "b@peer.test",
    "deleted": 1
  }
}
```

### `queue purge`

```json
{
  "ok": true,
  "command": "queue purge",
  "message": "Purged 3 queue entries",
  "data": {
    "path": "/var/lib/madmail/remote_queue",
    "deleted": 3
  }
}
```

### `endpoint-cache list`

```json
{
  "ok": true,
  "command": "endpoint-cache list",
  "data": {
    "entries": [
      {
        "lookup_key": "mail.partner.com",
        "target_host": "smtp.partner.com",
        "comment": "Route via partner"
      }
    ]
  }
}
```

### `endpoint-cache set` / `get` / `remove`

```json
{
  "ok": true,
  "command": "endpoint-cache set",
  "message": "Entry saved",
  "data": {
    "lookup_key": "mail.partner.com",
    "target_host": "smtp.partner.com",
    "comment": "Route via partner"
  }
}
```

### `sharing list`

```json
{
  "ok": true,
  "command": "sharing list",
  "data": {
    "links": [
      {
        "slug": "alice",
        "url": "https://example.org/alice.vcf",
        "name": "Alice"
      }
    ]
  }
}
```

### `sharing status`

`source` is `config` when no override is saved, and `database` after `enable` or `disable`. `config_enabled` is the file fallback. `reload_required` is `false` in both cases: `madmail reload` is not how this setting is applied. `file_change_requires_restart` is true when `source` is `config`. A saved row applies on the next HTTP request. A file-only value is the one captured at process start.

```json
{
  "ok": true,
  "command": "sharing status",
  "data": {
    "enabled": false,
    "source": "config",
    "config_enabled": false,
    "reload_required": false,
    "file_change_requires_restart": true
  }
}
```

### `sharing enable`

Same `data` fields as `sharing status`, with `enabled` true and `source` set to `database`. `message` is `Contact sharing enabled`.

### `sharing disable`

Same `data` fields as `sharing status`, with `enabled` false and `source` set to `database`. `message` is `Contact sharing disabled`. Saved links are not deleted.

### `sharing create` / `edit` / `reserve` / `remove`

```json
{
  "ok": true,
  "command": "sharing create",
  "message": "Share link created",
  "data": {
    "slug": "alice",
    "url": "https://example.org/alice.vcf",
    "name": "Alice"
  }
}
```

---

## Services & limits

### `port status`

```json
{
  "ok": true,
  "command": "port status",
  "data": {
    "services": [
      { "name": "smtp", "port": "25", "mode": "public" },
      { "name": "http", "port": "80", "mode": "public", "enabled": true },
      { "name": "https", "port": "443", "mode": "public", "enabled": true }
    ]
  }
}
```

### `port smtp set` / `local` / `public` / `reset`

```json
{
  "ok": true,
  "command": "port smtp set",
  "message": "SMTP port set to 2525",
  "data": {
    "name": "smtp",
    "port": "2525"
  }
}
```

### `port http` / `port https` status

`enabled` is present for HTTP and HTTPS only.

```json
{
  "ok": true,
  "command": "port",
  "data": {
    "name": "https",
    "port": "443",
    "mode": "public",
    "enabled": true
  }
}
```

### `port http enable` / `disable` / `port https enable` / `disable`

```json
{
  "ok": true,
  "command": "port",
  "message": "https disabled",
  "data": {
    "name": "https",
    "enabled": false,
    "reload_required": true
  }
}
```

### `message-size status`

```json
{
  "ok": true,
  "command": "message-size status",
  "data": {
    "appendlimit": "100M",
    "max_message_size": "100M",
    "effective_bytes": 104857600,
    "source": "db"
  }
}
```

`source` is `"protected"` (an environment variable or `settings { }` entry controls the limit), `"db"`, or `"config"`. `appendlimit` / `max_message_size` are the protected or stored values, or null when neither exists.

### `message-size set` / `reset`

```json
{
  "ok": true,
  "command": "message-size set",
  "message": "Message size limit set to 100M",
  "data": {
    "appendlimit": "100M",
    "max_message_size": "100M",
    "effective_bytes": 104857600
  }
}
```

### `language status`

```json
{
  "ok": true,
  "command": "language status",
  "data": {
    "current": "en",
    "config_default": "en",
    "source": "config"
  }
}
```

`source` is `"protected"` when an environment variable or `settings { }` entry controls the language, `"db"` when a DB override is active, and `"config"` otherwise.

### `language set` / `reset`

```json
{
  "ok": true,
  "command": "language set",
  "message": "Website language set to fa",
  "data": {
    "language": "fa"
  }
}
```

### `webimap status` / `websmtp status`

```json
{
  "ok": true,
  "command": "webimap status",
  "data": {
    "enabled": true,
    "service": "WebIMAP HTTP API"
  }
}
```

### `webimap enable` / `disable` (and `websmtp`)

```json
{
  "ok": true,
  "command": "webimap enable",
  "message": "WebIMAP HTTP API enabled",
  "data": {
    "enabled": true
  }
}
```

### `proxy status`

```json
{
  "ok": true,
  "command": "proxy status",
  "data": {
    "configured": true,
    "enabled": true,
    "port": "8388",
    "cipher": "aes-128-gcm",
    "cipher_source": "config",
    "password_db_override": false,
    "shadowsocks_url": "ss://YWVzLTEyOC1nY206c2VjcmV0@mail.example:8388",
    "ws_enabled": false,
    "grpc_enabled": false
  }
}
```

When Shadowsocks is not configured (`ss_addr` / `ss_password` missing), `configured` and `enabled` are `false` and string fields are empty.

### `iroh status`

```json
{
  "ok": true,
  "command": "iroh status",
  "data": {
    "configured": true,
    "admin_enabled": true,
    "runtime_enabled": true,
    "port": 3340,
    "local_only": false,
    "relay_url": "http://203.0.113.50:3340",
    "listening": false,
    "reload_required": false
  }
}
```

`runtime_enabled` is `configured && admin_enabled`. `listening` is a best-effort localhost TCP probe.

### `iroh install`

```json
{
  "ok": true,
  "command": "iroh install",
  "message": "Iroh installed and enabled",
  "data": {
    "configured": true,
    "config_updated": true,
    "enabled": true,
    "relay_url": "http://203.0.113.50:3340",
    "reload_required": true
  }
}
```

### `iroh enable` / `disable`

```json
{
  "ok": true,
  "command": "iroh enable",
  "message": "Iroh enabled",
  "data": {
    "enabled": true,
    "reload_required": true
  }
}
```

### `proxy enable` / `disable`

```json
{
  "ok": true,
  "command": "proxy enable",
  "message": "Shadowsocks proxy enabled",
  "data": {
    "enabled": true,
    "reload_required": true
  }
}
```

### `proxy cipher status`

```json
{
  "ok": true,
  "command": "proxy cipher status",
  "data": {
    "cipher": "aes-128-gcm",
    "db_override": null,
    "source": "config",
    "protected_by": null
  }
}
```

`source` is `"protected"` when an explicit source controls the cipher, `"db"` when a DB override is active, and `"config"` otherwise. `db_override` holds the stored value when a row exists; `protected_by` names the protecting source or is `null`. `proxy status` reports the same three values as `cipher_source`; its `password_db_override` is `true` only when a stored password row exists.

### `proxy cipher set` / `reset`

```json
{
  "ok": true,
  "command": "proxy cipher set",
  "message": "Proxy setting updated",
  "data": {
    "value": "aes-256-gcm",
    "reload_required": true
  }
}
```

`reset` returns `effective`, `source`, and `reload_required` instead of `value`.

### `proxy password status`

```json
{
  "ok": true,
  "command": "proxy password status",
  "data": {
    "configured": true,
    "db_override": false,
    "source": "config",
    "protected_by": null
  }
}
```

`db_override` is `true` when a stored password row exists. `source` and `protected_by` follow `proxy cipher status`. Password values are never included in JSON output.

### `proxy password set` / `reset`

```json
{
  "ok": true,
  "command": "proxy password set",
  "message": "Proxy setting updated",
  "data": {
    "value": "new-secret",
    "reload_required": true
  }
}
```

`reset` omits `value` and returns `effective`, `source`, and `reload_required`. The effective password is not echoed.

### `push status`

```json
{
  "ok": true,
  "command": "push status",
  "data": {
    "mode": "auto",
    "runtime_enabled": true,
    "failures": 0,
    "auto_disable_threshold": 5
  }
}
```

### `push auto` / `on` / `off`

```json
{
  "ok": true,
  "command": "push",
  "message": "Push mode set to auto",
  "data": {
    "mode": "auto",
    "runtime_enabled": true
  }
}
```

### `tasks list`

```json
{
  "ok": true,
  "command": "tasks list",
  "data": {
    "tasks": [
      {
        "name": "prune-old-messages",
        "description": "Delete messages older than retention",
        "enabled": true
      }
    ],
    "message_retention": "Some(720h)",
    "unused_account_retention": null,
    "periodic_jobs_enabled": true
  }
}
```

### `tasks run`

```json
{
  "ok": true,
  "command": "tasks run",
  "data": {
    "task": "prune-old-messages",
    "deleted_messages": 42,
    "deleted_accounts": 0
  }
}
```

Certificate renewal task:

```json
{
  "ok": true,
  "command": "tasks run",
  "data": {
    "task": "renew-certificate",
    "skipped": false,
    "renewed": true,
    "detail": "certificate renewed"
  }
}
```

### `tasks run-all`

```json
{
  "ok": true,
  "command": "tasks run-all",
  "data": {
    "outcomes": [
      { "task": "prune-old-messages", "deleted_messages": 10 },
      { "task": "prune-unused-accounts", "deleted_accounts": 1 }
    ]
  }
}
```

---

## Web content

### `html-export`

```json
{
  "ok": true,
  "command": "html-export",
  "message": "Exported 53 files",
  "data": {
    "dest": "/var/lib/madmail/www",
    "files": 53,
    "warning": null
  }
}
```

`warning` is a string when the command runs in a container and `dest` is outside the state and config directories (the files may be lost when the container is recreated).

### `html-serve`

```json
{
  "ok": true,
  "command": "html-serve",
  "message": "Updated config to serve HTML from /var/lib/madmail/www",
  "data": {
    "config": "/etc/madmail/madmail.conf",
    "embedded": false,
    "www_dir": "/var/lib/madmail/www",
    "warning": null
  }
}
```

Setting `embedded` reverts to built-in HTML (`embedded: true`, `www_dir: null`). `warning` follows the same rule as `html-export`.

### `html-migrate`

```json
{
  "ok": true,
  "command": "html-migrate",
  "message": "Migrated 3 file(s), 2 QR/static",
  "data": {
    "config": "/etc/maddy/maddy.conf",
    "www_dir": "/var/lib/maddy/www",
    "scanned": 12,
    "go_style_files": ["index.html", "info.html"],
    "migrated": ["index.html", "info.html"],
    "qr_legacy_files": ["index.html", "main.js"],
    "qr_migrated": ["index.html", "main.js", "qrcode.min.js"],
    "qrcode_js_copied": true,
    "main_js_qr_helper_added": true,
    "literal_brace_warnings": [],
    "backups": ["/var/lib/maddy/www/index.html.go-template.bak"],
    "errors": [],
    "action": "migrated"
  }
}
```

`action` may be `noop_embedded`, `noop_already_migrated`, `skipped_noninteractive`, `declined`, or `migrated`. Use `--yes` with `--json` to apply without a TTY.

Also rewrites legacy `/qr?data=` to client-side QR and may copy `qrcode.min.js`. `literal_brace_warnings` lists suspicious `{%` / `{{` in content (not auto-fixed).

---

## Planned commands

These commands are not implemented yet. With `--json`, they return the **error envelope**:

```json
{
  "ok": false,
  "error": "'madmail creds' is not implemented in madmail-v2 yet."
}
```

Affected: `creds`, `exchanger`, `hash`, `imap-acct`, `imap-mboxes`, `imap-msgs`, `migrate-pgp-config`, `submission-access`.

---

## Scripting example

```bash
#!/bin/sh
set -e
TOKEN=$(madmail --json admin-token | jq -r '.data.token')
OPEN=$(madmail --json registration status | jq -r '.data.open')
echo "token length: ${#TOKEN}, registration open: $OPEN"
```

Parse failures:

```bash
if ! madmail --json accounts create bob@example.org --password secret 2>err.json; then
  jq -r '.error' err.json
fi
```

---
[← CLI index](README.md) · [Global flags](global-flags.md)

[Source: `crates/chatmail/src/ctl/output.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/ctl/output.rs)
