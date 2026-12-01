# Enable debug logging

[فارسی](debug-logging-fa.md) · [Русский](debug-logging-ru.md)

Enable debug logging when you need more detail about SMTP, IMAP, or message
delivery. Edit the configuration file Madmail reads at startup. For a standard
installation this is `/etc/madmail/madmail.conf`. If the service uses
`--config`, edit the file named there. On a systemd installation, check the
service command with `sudo systemctl show madmail -p ExecStart`.

## Madmail configuration file

Set these directives at the top level of `madmail.conf`, outside all blocks.
Replace an existing top-level `debug` or `log` directive if present.

```conf
debug true
log stderr
```

`debug true` selects debug verbosity. `log stderr` sends the output to the
service log. You can use an absolute file path in place of `stderr` if
the Madmail service user has permission to write there.

## TOML configuration file

If Madmail uses a `.toml` file, set these keys at the top level, before any
table headers.

```toml
debug = true
log = "stderr"
```

## Restart and read the logs

For a systemd installation, run the following commands. Reproduce the issue
while the log is open. Press Ctrl+C to stop following the log.

```sh
sudo systemctl restart madmail
sudo journalctl -u madmail -f
```

For the official Docker Compose deployment, edit `madmail.conf` in the
host directory set by `MADMAIL_CONFIG_DIR` (default `/etc/madmail`).
From the Compose project directory, run the following commands.

```sh
docker compose restart madmail
docker compose logs -f madmail
```

When you finish troubleshooting, restore the previous `debug` and `log`
settings and restart Madmail again. If you previously used the default
No-Log settings, set `debug false` and `log off` in `madmail.conf`, or
`debug = false` and `log = "off"` in TOML.
