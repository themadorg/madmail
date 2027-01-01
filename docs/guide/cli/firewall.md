# `firewall`

Create or remove inbound Windows Firewall rules for the Madmail listeners. Windows only: on other platforms the command exits with an error; open ports with your distribution's firewall (firewalld, ufw, nftables) instead.

The Windows installer runs `apply` when its firewall task is selected, and `madmail install … --firewall` does the same.

## Synopsis

```powershell
madmail firewall apply [--turn] [--ss] [--iroh]
madmail firewall remove
```

## Global flags

| Flag | Alias | Environment | Default | Description |
|------|-------|-------------|---------|-------------|
| `--config` | — | `CHATMAIL_CONFIG` | `/etc/madmail/madmail.conf` (or `./data/chatmail.toml` when present) | Path to the server config file |
| `--state-dir` | `--libexec` | `CHATMAIL_STATE_DIR` | `/var/lib/madmail` (or `./data` when it contains state) | Persistent state directory (`credentials.db`, maildirs, `admin_token`, …) |
| `--json` | — | — | off | Emit machine-readable JSON on stdout (no decorative text or QR codes) |

## Subcommands

| Subcommand | Description |
|------------|-------------|
| `apply` | Add allow rules for SMTP (25), IMAP (143), submission (587, 465), IMAPS (993), HTTP (80), and HTTPS (443) |
| `remove` | Delete every rule whose display name starts with `Madmail` |

## `apply` options

| Option | Description |
|--------|-------------|
| `--turn` | Also open TURN control (UDP and TCP 3478) and the media relay UDP range. The range comes from `turn_relay_port_min` / `turn_relay_port_max` in the config file, or 49152–65535 when they are not set. Run `apply --turn` again after changing the range. A range set in the database (admin API or dashboard settings) is not read; open that range by hand. |
| `--ss` | Also open Shadowsocks (TCP 8388) |
| `--iroh` | Also open the Iroh relay (TCP 3340) |

Rules are named `Madmail (<label>)`, for example `Madmail (SMTP)`, `Madmail (TURN-relay)`.

## Example

Elevated PowerShell:

```powershell
$cfg = "$env:ProgramData\Madmail\config\madmail.conf"
& "C:\Program Files\Madmail\madmail.exe" --config $cfg firewall apply --turn
Get-NetFirewallRule -DisplayName "Madmail*" | Format-Table DisplayName, Enabled
```

## JSON output (`--json`)

`apply`:

```json
{"ok": true, "command": "firewall", "data": {"applied": true, "rules": ["Madmail (SMTP)", "…"], "turn": true, "ss": false, "iroh": false}}
```

`remove`:

```json
{"ok": true, "command": "firewall", "data": {"removed": 10}}
```


---
[← CLI index](README.md) · [Global flags](global-flags.md) · [Windows packaging](../../../packaging/windows/README.md)

[Source: `crates/chatmail/src/ctl/firewall_cmd.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/ctl/firewall_cmd.rs)
