# Madmail CLI reference

The `madmail` binary is a single executable that both **runs the mail server** and provides **operator tools** (Madmail/maddy compatible). In development builds the crate binary may be named `chatmail`; production installs use `madmail`.

```bash
madmail --help
madmail <command> --help
```

Operator-only account/quota notifications are configured in the dashboard or
admin RPC. See [Operator webhooks](../operator-webhooks.md) and
[`admin-web`](admin-web.md) / [`admin-token`](admin-token.md) for access.

Practical configuration recipes: multi-domain addresses, selective JIT
registration, and CLI provisioning ([English](../recipes/server-domains_en.md) /
[فارسی](../recipes/server-domains_fa.md)).

## Configuration sources

Operational settings resolve as **environment > explicit config file setting >
database > defaults**. Only a `CHATMAIL_*` variable, a `.conf` `settings { }` entry,
or a top-level TOML setting protects a value; listener lines and other module
directives are defaults that CLI changes override. CLI writes and resets fail with
`configuration_locked` (exit status 1) when such a source protects the setting. Change that source and restart the service to unlock
it. See [configuration sources and examples](../configuration.md).

Raw mail over WSS: [`websocket-bridge`](websocket-bridge.md) (disabled by default).

## Global flags

Every subcommand accepts:

| Flag | Alias | Env | Default |
|------|-------|-----|---------|
| `--config` | — | `CHATMAIL_CONFIG` | `/etc/madmail/madmail.conf` |
| `--state-dir` | `--libexec` | `CHATMAIL_STATE_DIR` | `/var/lib/madmail` |
| `--json` | — | — | off (machine-readable stdout) |

Details: [global-flags.md](global-flags.md) · [JSON schemas](json-output.md)

## Command aliases

| Alias | Canonical command |
|-------|-------------------|
| [`dns-cache`](dns-cache.md) | [`endpoint-cache`](endpoint-cache.md) |
| [`reg-tokens`](reg-tokens.md) | [`registration-tokens`](registration-tokens.md) |
| [`tokens`](tokens.md) | [`registration-tokens`](registration-tokens.md) |
| [`update`](update.md) | [`upgrade`](upgrade.md) |
| [`ban-list`](ban-list.md) | [`accounts ban-list`](accounts-ban-list.md) |
| [`create-user`](create-user.md) | [`accounts create-random`](accounts-create-random.md) |
| [`pr`](pr.md) | [`proxy`](proxy.md) |

Port service aliases: `submission_tls` → `submission-tls`, `imap_tls` → `imap-tls`, `ss` → `shadowsocks`.

## Server lifecycle

### [`run`](run.md)


### [`install`](install.md)

Full CLI reference for new setup and existing-installation repair:

- [System versus local mode, effects and prerequisites](install.md#choose-the-operation)
- [Custom-path host setup](install.md#new-server-with-custom-paths)
- [User-only and systemd-only repair](install.md#repair-only-the-service-account-or-systemd-unit)
- [Every install option](install.md#all-install-options)
- [Dry-run, JSON and troubleshooting](install.md#preview-and-json-output)


### [`uninstall`](uninstall.md)


### [`upgrade`](upgrade.md)


### [`update`](update.md)


### [`legacy-migrate`](legacy-migrate.md)

Point a legacy `maddy` command and systemd unit at the active `madmail` binary. `upgrade` and `update` ask before doing this on a terminal. Use the command once when an older updater left the service on the previous executable, or when that question was skipped.


### [`reload`](reload.md)


### [`completion`](completion.md)


### [`version`](version.md)


### [`status`](status.md)


### [`monitor`](monitor.md)

Live connection and throughput stats; metrics are disabled by default in new installations.

- [`status`](monitor-status.md) — inspect saved configuration.
- [`enable`](monitor-enable.md) — enable the endpoint, then restart the server.
- [`disable`](monitor-disable.md) — disable the endpoint, then restart the server.


### [`db`](db.md)

- [`sqlite-to-postgres`](db-sqlite-to-postgres.md)

## Admin & access

### [`admin-token`](admin-token.md)


### [`admin-api`](admin-api.md)

- [`path`](admin-api-path.md)

### [`admin-web`](admin-web.md)

- [`disable`](admin-web-disable.md)
- [`enable`](admin-web-enable.md)
- [`path`](admin-web-path.md)
- [`status`](admin-web-status.md)

### [`certificate`](certificate.md)

- [`autocert`](certificate-autocert.md)
- [`autocert enable`](certificate-autocert-enable.md)
- [`autocert status`](certificate-autocert-status.md)
- [`get`](certificate-get.md)
- [`regenerate`](certificate-regenerate.md)
- [`status`](certificate-status.md)

## Accounts & registration

### [`accounts`](accounts.md)

- [`ban`](accounts-ban.md)
- [`ban-list`](accounts-ban-list.md)
- [`create`](accounts-create.md)
- [`create-random`](accounts-create-random.md)
- [`delete`](accounts-delete.md)
- [`delete-all`](accounts-delete-all.md)
- [`export`](accounts-export.md)
- [`import`](accounts-import.md)
- [`info`](accounts-info.md)
- [`status`](accounts-status.md)
- [`unban`](accounts-unban.md)

### [`ban-list`](ban-list.md)


### [`blocklist`](blocklist.md)

- [`add`](blocklist-add.md)
- [`list`](blocklist-list.md)
- [`remove`](blocklist-remove.md)

### [`create-user`](create-user.md)


### [`delete`](delete.md)


### [`registration`](registration.md)

- [`close`](registration-close.md)
- [`open`](registration-open.md)
- [`status`](registration-status.md)

### [`registration-tokens`](registration-tokens.md)

- [`create`](registration-tokens-create.md)
- [`delete`](registration-tokens-delete.md)
- [`list`](registration-tokens-list.md)
- [`status`](registration-tokens-status.md)

### [`creds`](creds.md) *(planned)*

## Policy & delivery

### [`dkim`](dkim.md)

Outbound federation DKIM (selector `default`): print `d=`, key paths, and the TXT to publish; check DNS; status.

- [`show`](dkim-show.md)
- [`check`](dkim-check.md)
- [`status`](dkim-status.md)

### [`federation`](federation.md)

- [`allow`](federation-allow.md)
- [`block`](federation-block.md)
- [`dismiss`](federation-dismiss.md)
- [`dismiss-flush`](federation-dismiss-flush.md)
- [`dismiss-list`](federation-dismiss-list.md)
- [`failures`](federation-failures.md)
- [`flush`](federation-flush.md)
- [`list`](federation-list.md)
- [`policy`](federation-policy.md)
- [`remove`](federation-remove.md)
- [`status`](federation-status.md)
- [`transport`](federation-transport.md)
- [`transport set`](federation-transport-set.md)
- [`undismiss`](federation-undismiss.md)

### [`endpoint-cache`](endpoint-cache.md)

- [`get`](endpoint-cache-get.md)
- [`list`](endpoint-cache-list.md)
- [`remove`](endpoint-cache-remove.md)
- [`set`](endpoint-cache-set.md)

### [`sharing`](sharing.md)

- [`create`](sharing-create.md)
- [`disable`](sharing-disable.md)
- [`edit`](sharing-edit.md)
- [`enable`](sharing-enable.md)
- [`list`](sharing-list.md)
- [`remove`](sharing-remove.md)
- [`reserve`](sharing-reserve.md)
- [`status`](sharing-status.md)

### [`queue`](queue.md)

Outbound delivery queue (`remote_queue`): status, list, show, remove, purge.


### [`exchanger`](exchanger.md) *(planned)*


### [`submission-access`](submission-access.md) *(planned)*


### [`openrelay`](openrelay.md)

- [`status`](openrelay-status.md)
- [`enable`](openrelay-enable.md)
- [`disable`](openrelay-disable.md)


### [`shared-port`](shared-port.md)

IMAP / submission on the HTTPS port (443). Alias: `madmail alpn`.

- `status`
- `enable [imap|smtp|both]`
- `disable [imap|smtp|both]`

## Services & limits

### [`port`](port.md)

- [`status`](port-status.md)
- [`smtp`](port-smtp.md)
- [`submission`](port-submission.md)
- [`submission-tls`](port-submission-tls.md)
- [`imap`](port-imap.md)
- [`imap-tls`](port-imap-tls.md)
- [`turn`](port-turn.md)
- [`sasl`](port-sasl.md)
- [`iroh`](port-iroh.md)
- [`shadowsocks`](port-shadowsocks.md)
- [`http`](port-http.md)
- [`https`](port-https.md)

### [`message-size`](message-size.md)

- [`reset`](message-size-reset.md)
- [`set`](message-size-set.md)
- [`status`](message-size-status.md)

### [`webimap`](webimap.md)

- [`disable`](webimap-disable.md)
- [`enable`](webimap-enable.md)
- [`status`](webimap-status.md)

### [`websocket-bridge`](websocket-bridge.md)

`enable`, `disable`, `status` — raw IMAP/SMTP over WSS; disabled by default.

### [`webmail-cors`](webmail-cors.md)

Browser CORS origins for WebIMAP, WebSMTP, and `POST /new` (alias `webmail-dev`).

### [`websmtp`](websmtp.md)

- [`disable`](websmtp-disable.md)
- [`enable`](websmtp-enable.md)
- [`status`](websmtp-status.md)

### [`firewall`](firewall.md)

Windows only: `apply`, `remove` — inbound Windows Firewall rules for the listeners.

### [`push`](push.md)

- [`auto`](push-auto.md)
- [`off`](push-off.md)
- [`on`](push-on.md)
- [`status`](push-status.md)

### [`proxy`](proxy.md)

Alias: [`pr`](pr.md).

- [`status`](proxy-status.md)
- [`enable`](proxy-enable.md)
- [`disable`](proxy-disable.md)
- [`cipher`](proxy-cipher.md)
- [`cipher status`](proxy-cipher-status.md)
- [`cipher set`](proxy-cipher-set.md)
- [`cipher reset`](proxy-cipher-reset.md)
- [`password`](proxy-password.md)
- [`password status`](proxy-password-status.md)
- [`password set`](proxy-password-set.md)
- [`password reset`](proxy-password-reset.md)

### [`iroh`](iroh.md)

- [`status`](iroh-status.md)
- [`install`](iroh-install.md)
- [`enable`](iroh-enable.md)
- [`disable`](iroh-disable.md)

### [`language`](language.md)

- [`reset`](language-reset.md)
- [`set`](language-set.md)
- [`status`](language-status.md)

### [`tasks`](tasks.md)

- [`list`](tasks-list.md)
- [`run`](tasks-run.md)
- [`run-all`](tasks-run-all.md)

## Web content

### [`html-export`](html-export.md)


### [`html-serve`](html-serve.md)


### [`html-migrate`](html-migrate.md)

## IMAP tooling

### [`imap-acct`](imap-acct.md) *(planned)*


### [`imap-mboxes`](imap-mboxes.md) *(planned)*


### [`imap-msgs`](imap-msgs.md) *(planned)*

## Utilities

### [`hash`](hash.md) *(planned)*


### [`migrate-pgp-config`](migrate-pgp-config.md) *(planned)*

## Typical workflow

1. [install](install.md) the server
2. `systemctl enable --now madmail` or `madmail run`
3. [admin-token](admin-token.md) to log into the admin UI
4. Change settings via CLI or web admin
5. [reload](reload.md) to apply DB-backed changes
6. [upgrade](upgrade.md) for signed binary updates

## Related docs

- [Native install guide](../install.md)
- [Docker guide](../docker.md)
- [Kubernetes (Helm) guide](../kubernetes.md)
- [CLI tools (TDD)](../../TDD/14-cli-tools.md) — implementation parity, `ctl/` module map, Madmail Go references
- [TDD index](../../TDD/README.md) — architecture and crate map

[Source: `crates/chatmail-config/src/cli.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail-config/src/cli.rs)
