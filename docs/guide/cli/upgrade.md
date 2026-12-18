# `upgrade`

Replace the running binary with a **signed** build from a local path or `http://` / `https://` URL.


## Synopsis

```bash
madmail upgrade <PATH_OR_URL> [--accept-unsafe-https] [--approve-unverified]
```

## Global flags

| Flag | Alias | Environment | Default | Description |
|------|-------|-------------|---------|-------------|
| `--config` | — | `CHATMAIL_CONFIG` | `/etc/madmail/madmail.conf` (or `./data/chatmail.toml` when present) | Path to the server config file |
| `--state-dir` | `--libexec` | `CHATMAIL_STATE_DIR` | `/var/lib/madmail` (or `./data` when it contains state) | Persistent state directory (`credentials.db`, maildirs, `admin_token`, …) |

## Command flags

| Flag | Description |
|------|-------------|
| `--accept-unsafe-https` | Allow HTTPS downloads when the server TLS certificate is self-signed or otherwise untrusted. Without this flag, certificate verification is enforced; on an interactive TTY you may be prompted `[y/N]`. Ed25519 signature verification of the binary always still runs. |
| `--approve-unverified` | Approve a local binary that fails Ed25519 verification. Madmail prints `WARNING: SIGNATURE UNVERIFIED` before host preflight. URLs and `latest` reject this flag. |

## Arguments

| Argument | Description |
|----------|-------------|
| `PATH_OR_URL` | Local path to signed binary, or URL to download a raw signed binary or `.tar.gz` / `.tgz` release archive (max 100 MB) |

## How it works

1. Downloads the file if a URL is given. **HTTPS verifies TLS certificates by default.** Self-signed/untrusted certs require `--accept-unsafe-https` or an interactive yes. `http://` is unchanged.
2. If the URL ends in `.tar.gz` or `.tgz`, extracts the `madmail` binary from the archive first.
3. Verifies an **Ed25519 signature** in the last 64 bytes of the binary.
4. **Host preflight:** runs the new binary with `version` on this machine. If it cannot execute (wrong glibc / loader error), the upgrade **aborts** — services stay up and the live binary is not touched.
5. Copies the current executable to a sibling `*.prev` backup (e.g. `/usr/local/bin/madmail.prev`).
6. Stops the systemd service. A separate `iroh-relay.service` from a legacy install is stopped too when systemd has it loaded (installed and not masked). Madmail v2 runs the relay itself, so most hosts have no such unit and this step is skipped.
7. Replaces the current executable.
8. Re-runs the smoke check on the installed path; on failure, **restores `*.prev`**, restarts services, and errors out.
9. **Custom www templates:** runs the new binary’s [`html-migrate`](html-migrate.md) against `--config`. If `www_dir` points at a custom site that still uses Go `html/template` syntax and/or legacy `/qr?data=` QR image URLs, you are prompted to convert (Minijinja + client-side QR; backups as `*.go-template.bak` / `main.js.qr-compat.bak`). Decline or non-interactive sessions leave files unchanged; re-run `madmail html-migrate --yes` later if needed.
10. Restarts the systemd service when applicable and refreshes man/completions. A previous working binary remains at `*.prev` for manual rollback if needed.

## Explicit approval for a local binary

Use this option only for a local binary you trust, such as a build you produced yourself. Madmail's raw signature trailer cannot reliably distinguish a missing signature from an invalid one, so explicit approval covers either. The command still runs host preflight and the normal install and rollback workflow.

```text
$ sudo madmail update --approve-unverified ./madmail
WARNING: SIGNATURE UNVERIFIED
Proceeding with the explicitly approved local binary.
🧪 Preflight: running binary (`version`) on this host...
```

With `--json`, the warning goes to stderr and a successful update reports `data.signature_ok: false`. Approved binaries get a separate version ID when installed into the version tree. To install them again, rerun `update --approve-unverified` with the local binary. `versions use` requires a valid signature.

## Linux release variants

Official GitHub Releases ship more than one Linux build per architecture. **The default asset is not universal:**

| Asset (example) | When to use it |
|-----------------|----------------|
| `madmail-linux-amd64.tar.gz` | Debian 13, Ubuntu 24.04, Ubuntu 26.04, and AlmaLinux 10 |
| `madmail-linux-amd64-legacy.tar.gz` | Debian 12, Ubuntu 22.04, and Rocky Linux 9 (`GLIBC_2.38` / `GLIBC_2.39` not found) |
| `madmail-linux-amd64-musl.tar.gz` | musl / static-ish alternative |
| `…-arm64…` / `…-arm64-legacy…` / `…-arm64-musl…` | Same matrix for arm64 |

If you originally installed `*-legacy` or `*-musl`, keep using that variant in `update` / `upgrade` URLs. Pointing a legacy host at the default tarball used to overwrite a working binary and brick the install; preflight + `*.prev` rollback prevent that.

## Examples

```bash
# Local signed binary
madmail upgrade /tmp/madmail-signed

# Default amd64 (newer glibc hosts)
madmail upgrade https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64.tar.gz

# Older distros / hosts that need the legacy build
madmail upgrade https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64-legacy.tar.gz

# musl alternative
madmail upgrade https://github.com/themadorg/madmail/releases/latest/download/madmail-linux-amd64-musl.tar.gz

madmail upgrade --accept-unsafe-https https://self-signed.example/madmail
```

## Legacy maddy command and service

A versioned upgrade activates `/usr/local/bin/madmail`. When `maddy.service` or `/usr/local/bin/maddy` still runs an older Madmail build, `upgrade` and `update` ask before rewriting that program path to the stable entry. The question is `[y/N]`. Answering no leaves the old command and service in place and warns that they can conflict with the new binary. The new release is still installed. `madmail legacy-migrate` switches the service later. `--json`, or a session with no terminal, switches the leftover service without asking. `--config`, the state directory, accounts, and the rest of `ExecStart` stay as they are.

The layout is inspected before services stop. Two Madmail installs with different config or state, or an `ExecStart` that is not a single command, abort the upgrade with the current service still running. After restart, the service main process has to be the new binary. A process that is still the old file restores the unit, the `maddy` command, and the previous version pointer.

A host that already ran an older `maddy upgrade` (the new file is at `/usr/local/bin/madmail`, and `maddy.service` still executes the previous file) uses the one-time command instead. The old updater cannot learn this step.

```bash
sudo /usr/local/bin/madmail legacy-migrate
```

Details: [legacy-migrate.md](legacy-migrate.md).

## Notes

- Only binaries signed with the official release key are accepted. There is **no** flag to install an unsigned or bad-signed binary — verification always runs and aborts on failure.
- Download URLs may be a raw signed binary or a GitHub-style `.tar.gz` / `.tgz` archive that contains a member named `madmail` (the signed binary). The archive is extracted first; signature verification always runs on that binary, never on the archive itself. Other archive formats (`.zip`, `.tar.bz2`, …) are rejected with a clear error.
- `--accept-unsafe-https` only relaxes **HTTPS transport** certificate checks (self-signed peers); it never weakens Ed25519 signature verification.
- Non-interactive / `--json` sessions cannot prompt; pass `--accept-unsafe-https` explicitly when needed.
- Requires appropriate permissions to replace `/usr/local/bin/madmail`.
- After a successful upgrade, `madmail.prev` next to the install path is the previous binary (manual rollback: `sudo cp /usr/local/bin/madmail.prev /usr/local/bin/madmail && sudo systemctl start madmail`).

## JSON output (`--json`)

```bash
madmail upgrade --json
```

Success stdout:

```json
{"ok": true, "command": "upgrade", "data": { ... }}
```

Schema: [json-output.md](json-output.md#upgrade).


---
[← CLI index](README.md) · [Global flags](global-flags.md)

[Source: `crates/chatmail/src/upgrade.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/upgrade.rs)
