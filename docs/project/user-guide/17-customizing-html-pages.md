# Customizing the HTML Pages and Web Interface

Every chatmail server serves a public web interface. This includes the main page, registration (`/new`), contact sharing, invite pages, documentation at `/docs/`, and other assets.

By default it uses the built-in pages that ship with the server. You can customize these pages to match your own branding, language, or requirements.

## Why Customize the HTML?

Common reasons include:

- Adding your own logo, colors, or domain branding.
- Providing instructions in your local language.
- Adding specific rules, legal notices, or contact information.
- Creating a minimal or "stealth" public appearance.
- Hosting your own customized version of the documentation.

## How It Works

The server supports a setting called `www_dir`. When this is configured, the server will look for files in your custom directory first. If a requested file is not found there, it falls back to the built-in version.

This means you only need to provide the files you want to change — everything else continues to work normally.

### Setting a Custom WWW Directory

**Linux** — add to the config (path example):

```toml
www_dir = "/var/lib/madmail/www"
```

Or use the CLI:

```bash
# Linux
sudo madmail html-serve /var/lib/madmail/www

# Windows (elevated PowerShell; ProgramData layout)
& "C:\Program Files\Madmail\madmail.exe" `
  --config "$env:ProgramData\Madmail\config\madmail.conf" `
  --state-dir "$env:ProgramData\Madmail\data" `
  html-serve "$env:ProgramData\Madmail\www"
```

To go back to the built-in (embedded) files:

```bash
madmail html-serve embedded
# Windows: same command with --config / --state-dir as above
```

Then restart the service so it reads the new `www_dir` (`madmail reload` does not re-read the config file):

```bash
# Linux
sudo systemctl restart madmail

# Windows
Restart-Service Madmail
```

Make sure the directory is readable by the account the service runs as:

| Platform | Typical service account | Notes |
|----------|-------------------------|--------|
| Linux | `madmail` system user | `chown` / permissions on `www_dir` |
| Windows | **LocalSystem** (default SCM service) | Paths under `%ProgramData%\Madmail\` are fine; if you put `www` elsewhere, grant **Read** + traverse |

## Getting Started with Customization

### Linux

1. Create a directory (e.g. `/var/lib/madmail/www`).
2. Export defaults: `sudo madmail html-export /var/lib/madmail/www`
3. Edit the files you care about.
4. `sudo madmail html-serve /var/lib/madmail/www` then `sudo systemctl restart madmail`.

### Docker

Commands run inside the container, so use container paths. Export to `/var/lib/madmail/www`, which is on the state volume: other paths are read-only under the Compose setup or lost when the container is recreated. `html-serve` needs `/etc/madmail` mounted writable.

```bash
docker compose exec madmail madmail html-export /var/lib/madmail/www
docker compose exec madmail madmail html-serve /var/lib/madmail/www
docker compose restart madmail
```

Edit the files on the host under the state directory (`/var/lib/madmail/www` by default). For `docker run` with a read-only config mount, see [Custom HTML pages in Docker](../../guide/docker.md#custom-html-pages).

### Windows

1. Create `%ProgramData%\Madmail\www` (or another path LocalSystem can read).
2. Export defaults (elevated):

```powershell
$cfg = "$env:ProgramData\Madmail\config\madmail.conf"
$st  = "$env:ProgramData\Madmail\data"
$www = "$env:ProgramData\Madmail\www"
New-Item -ItemType Directory -Force -Path $www | Out-Null
& "C:\Program Files\Madmail\madmail.exe" --config $cfg --state-dir $st html-export $www
& "C:\Program Files\Madmail\madmail.exe" --config $cfg --state-dir $st html-serve $www
Restart-Service Madmail
```

3. Edit files under `$www`, hard-refresh the browser (Ctrl+Shift+R).
4. Revert: `html-serve embedded` + restart the service.

Many operators export the **entire** default tree once, then replace individual files over time. Missing files still fall back to the embedded defaults.

### Suggested Windows layout

```text
%ProgramData%\Madmail\
  config\madmail.conf     ← www_dir set by html-serve
  www\                    ← editable HTML/CSS/JS
  data\                   ← mail DB, admin_token (do not put secrets in www\)
```

## What You Can Customize

You can override most public-facing pages and assets, including:

- The main landing page (`index.html`)
- Registration and invite pages
- Contact sharing pages (`/share`)
- Documentation pages under `/docs/`
- CSS, images, and JavaScript
- Error pages

This gives you a lot of flexibility without having to modify the server binary itself.

## The Server's Own Documentation

Every running chatmail server also serves a full set of documentation at:

```
https://your-server/docs/
```

This documentation is multi-language and includes a guide specifically about HTML customization (often reachable at a path like `/docs/custom-html`).

This built-in guide matches the running server version and lists which files you can override and any special features available.

## Security Considerations

- The server will serve any static file it finds in the `www_dir`. Do not place sensitive files (private keys, database files, logs, etc.) in this directory.
- If you are using TLS (strongly recommended), your customized pages will be served over HTTPS.
- Be careful with JavaScript and forms — any custom code runs in the user's browser with the same origin as your server.

## Updating After Changes

After **content** edits under an existing `www_dir`, the server re-reads HTML from disk; a full restart is rarely required. After **`html-serve`** (changing the path or switching to `embedded`), restart the service (`systemctl restart madmail` / `Restart-Service Madmail` / `docker restart madmail`); `madmail reload` does not re-read the config file.

Users may need a hard refresh (Ctrl+Shift+R or Cmd+Shift+R) in the browser to see updated static assets.

## Go Madmail → madmail-v2 (template syntax)

Older Go Madmail pages used Go `html/template` markers such as `{{if .RegistrationOpen}}`, **`{{if not .RegistrationOpen}}`**, and `{{.MailDomain | cleanDomain}}`. madmail-v2 renders with **Minijinja** (`{% if RegistrationOpen %}`, `{% if not RegistrationOpen %}`, `{{ MailDomain | clean_domain }}`).

Leaving Go `{{if not .…}}` unconverted caused template errors (`unexpected '.'`). Runtime conversion and `html-migrate` both handle that form.

If you keep a customized `www_dir` from Go Madmail:

1. After binary upgrade, `madmail update` / `upgrade` offers to convert those files (or run `madmail html-migrate` yourself).
2. Accepting creates `*.go-template.bak` backups and rewrites HTML in place.
3. The server can still convert many Go forms at render time, but migrating on disk keeps your sources consistent with the v2 engine.
4. The same command also fixes **legacy QR** usage (`/qr?data=…` → client-side `setQrCodeImage` + `qrcode.min.js`). The old `/qr` HTTP endpoint is gone.

See the CLI reference: [html-migrate](../../guide/cli/html-migrate.md).

## Literal `{%` and `{{` in custom HTML (Obtainium URLs, etc.)

Minijinja treats **`{%`** and **`{{`** as template syntax everywhere in the file — including inside `href`, scripts, and plain text.

That breaks custom pages that embed deep links or app-store URLs containing those sequences. A common case is **Obtainium**-style links where URL-encoding produces `{%22` (a `{` followed by `%22…`).

**Symptoms:** HTTP 500 on the page; logs like `www template render` / `syntax error` mentioning the file.

**Fix:** wrap the literal content so the engine does not parse it:

```html
{% raw %}
<a href="https://example.com/install?config={%22id%22:%22app%22}">Download</a>
{% endraw %}
```

`html-migrate` **warns** about suspicious `{%` / `{{` sequences but does **not** auto-wrap them (that could break real templates). After editing, reload or restart the service.

## Common Examples

- Community servers adding local rules and support contact information.
- Organizations applying their corporate branding.
- Operators in restricted regions creating a minimal public footprint while keeping full functionality.
- Providing translated documentation tailored to local users.

## Further Reading

The reference shipped with your running server is at `/docs/custom-html` (or the equivalent path). It matches the madmail version you have installed.

You can also explore the `www-src/` directory in the source code to see the default structure and templates.

## Next

- Self-serving binary and built-in docs: see the [Quick Start guide](./02-quick-start.md)
- Managing the server day-to-day: [Admin & CLI](./07-admin-and-cli.md)
