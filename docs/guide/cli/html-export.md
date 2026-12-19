# `html-export`

Export the embedded default HTML (registration UI, static pages) to a directory for customization.


## Synopsis

```bash
madmail html-export <DEST_DIR>
```

## Global flags

| Flag | Alias | Environment | Default | Description |
|------|-------|-------------|---------|-------------|
| `--config` | — | `CHATMAIL_CONFIG` | `/etc/madmail/madmail.conf` (or `./data/chatmail.toml` when present) | Path to the server config file |
| `--state-dir` | `--libexec` | `CHATMAIL_STATE_DIR` | `/var/lib/madmail` (or `./data` when it contains state) | Persistent state directory (`credentials.db`, maildirs, `admin_token`, …) |


## Arguments

| Argument | Description |
|----------|-------------|
| `DEST_DIR` | Destination directory (created if needed) |

## Example

### Linux

```bash
sudo madmail html-export /var/lib/madmail/www
```

### Windows

```powershell
$cfg = "$env:ProgramData\Madmail\config\madmail.conf"
$st  = "$env:ProgramData\Madmail\data"
$www = "$env:ProgramData\Madmail\www"
New-Item -ItemType Directory -Force -Path $www | Out-Null
& "C:\Program Files\Madmail\madmail.exe" --config $cfg --state-dir $st html-export $www
```

### Docker

Paths are inside the container. Export to the state volume, the only place that is writable and kept:

```bash
docker exec madmail madmail html-export /var/lib/madmail/www
```

Any other path fails with `Read-only file system` under the Compose setup, or is lost when the container is recreated. Outside `/var/lib/madmail` and `/etc/madmail` the command prints a warning. See [Custom HTML pages in Docker](../docker.md#custom-html-pages).

Edit exported files, then point the server at them with [`html-serve`](html-serve.md). Full walkthrough: [Customizing HTML pages](../../project/user-guide/17-customizing-html-pages.md).

## JSON output (`--json`)

```bash
madmail html-export --json /var/lib/madmail/www
```

Success stdout (after the `Exported: …` progress lines):

```json
{"ok": true, "command": "html-export", "message": "Exported 53 files", "data": {"dest": "/var/lib/madmail/www", "files": 53, "warning": null}}
```

Schema: [json-output.md](json-output.md#html-export).


---
[← CLI index](README.md) · [Global flags](global-flags.md)

[Source: `crates/chatmail/src/ctl/html.rs`](https://github.com/themadorg/madmail/blob/main/crates/chatmail/src/ctl/html.rs)
