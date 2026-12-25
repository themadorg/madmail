# `html-serve`

Serve website HTML from an external directory instead of embedded defaults.


## Synopsis

```bash
madmail html-serve <WWW_DIR>
```

## Global flags

| Flag | Alias | Environment | Default | Description |
|------|-------|-------------|---------|-------------|
| `--config` | — | `CHATMAIL_CONFIG` | `/etc/madmail/madmail.conf` (or `./data/chatmail.toml` when present) | Path to the server config file |
| `--state-dir` | `--libexec` | `CHATMAIL_STATE_DIR` | `/var/lib/madmail` (or `./data` when it contains state) | Persistent state directory (`credentials.db`, maildirs, `admin_token`, …) |


## Arguments

| Argument | Description |
|----------|-------------|
| `WWW_DIR` | Path to HTML directory, or `embedded` to revert to built-in files |

## Example

### Linux

```bash
sudo madmail html-serve /var/lib/madmail/www
sudo madmail html-serve embedded
sudo systemctl restart madmail
```

### Docker

`html-serve` rewrites the config file, so `/etc/madmail` must be mounted writable. The Compose setup mounts it writable:

```bash
docker compose exec madmail madmail html-serve /var/lib/madmail/www
docker compose restart madmail
```

If the config is mounted `:ro`, run the command in a one-off container with a writable mount, then restart: see [Custom HTML pages in Docker](../docker.md#custom-html-pages). The directory must be one the madmail container can see, such as `/var/lib/madmail/www`; the command warns about other paths.

### Windows

```powershell
$cfg = "$env:ProgramData\Madmail\config\madmail.conf"
$st  = "$env:ProgramData\Madmail\data"
$www = "$env:ProgramData\Madmail\www"

& "C:\Program Files\Madmail\madmail.exe" --config $cfg --state-dir $st html-serve $www
# Revert to built-in pages:
# & "C:\Program Files\Madmail\madmail.exe" --config $cfg --state-dir $st html-serve embedded
Restart-Service Madmail
```

`html-serve` changes `www_dir` in the config file, which the server reads only at startup: restart the service (or container) to apply it. `madmail reload` is not enough. Edits to files inside an existing `www_dir` are live without a restart.

Operator walkthrough (export → edit → serve): [Customizing HTML pages](../../project/user-guide/17-customizing-html-pages.md).

## JSON output (`--json`)

```bash
madmail html-serve --json /var/lib/madmail/www
```

Success stdout:

```json
{"ok": true, "command": "html-serve", "message": "Updated config to serve HTML from /var/lib/madmail/www", "data": {"config": "/etc/madmail/madmail.conf", "embedded": false, "www_dir": "/var/lib/madmail/www", "warning": null}}
```

Schema: [json-output.md](json-output.md#html-serve).


---
[← CLI index](README.md) · [Global flags](global-flags.md)

[Source: `crates/chatmail/src/ctl/html.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/ctl/html.rs)
