# `update`

Alias for [`upgrade`](upgrade.md). Accepts the same local binary path, URL, or `latest` argument. On a terminal, both names ask before switching a leftover `maddy` service. `--json` and a non-terminal session switch that service without asking.


## Synopsis

```bash
madmail update <PATH_OR_URL> [--accept-unsafe-https] [--approve-unverified]
```

## Global flags

| Flag | Alias | Environment | Default | Description |
|------|-------|-------------|---------|-------------|
| `--config` | — | `CHATMAIL_CONFIG` | `/etc/madmail/madmail.conf` (or `./data/chatmail.toml` when present) | Path to the server config file |
| `--state-dir` | `--libexec` | `CHATMAIL_STATE_DIR` | `/var/lib/madmail` (or `./data` when it contains state) | Persistent state directory (`credentials.db`, maildirs, `admin_token`, …) |

## Command flags

| Flag | Description |
|------|-------------|
| `--accept-unsafe-https` | Same as [`upgrade`](upgrade.md) — allow HTTPS with untrusted TLS certificates (signature check still applies) |
| `--approve-unverified` | Approve a local binary that fails Ed25519 verification. Madmail prints `WARNING: SIGNATURE UNVERIFIED` before host preflight. URLs and `latest` reject this flag. |

## Arguments

| Argument | Description |
|----------|-------------|
| `PATH_OR_URL` | Local binary, `http://` / `https://` URL to a signed binary or `.tar.gz` / `.tgz` archive, or `latest` |

## Examples

```bash
madmail update /tmp/madmail-signed
madmail update --approve-unverified ./madmail

# Default amd64 (newer glibc)
madmail update https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64.tar.gz

# Older distros — use the matching variant you installed with
madmail update https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64-legacy.tar.gz
madmail update https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64-musl.tar.gz

madmail update --accept-unsafe-https https://self-signed.example/madmail
```

See [upgrade](upgrade.md) for full behavior: TLS policy, archive extract, signature verify, **host preflight**, **`*.prev` backup/rollback**, Linux release variants, systemd stop/replace/start, custom www template migration.

## JSON output (`--json`)

```bash
madmail update --json /tmp/madmail-signed
```

Success stdout:

```json
{"ok": true, "command": "upgrade", "data": {}}
```

See the [JSON output schema](json-output.md#upgrade--update) for explicit approval results.


---
[← CLI index](README.md) · [Global flags](global-flags.md)

[Source: `crates/chatmail/src/upgrade.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/upgrade.rs)
