# Windows packaging

Operator-facing Windows installers and release binaries for Madmail.

> Epic: [#103](https://github.com/themadorg/madmail/issues/103).  
> CI: merges to **`main`** validate Windows (lint / smoke / arm64); **GitHub Releases** build Inno setup and attach `madmail.exe` + `setup.exe` (see [CI](#ci)).

## Artifacts

| File | Arch | Notes |
|------|------|--------|
| `madmail-windows-amd64.exe` | x64 | Server + CLI (`chatmail` package) |
| `madmail-tray-windows-amd64.exe` | x64 | System tray helper |
| `madmail-windows-arm64.exe` | arm64 | Server + CLI |
| `madmail-tray-windows-arm64.exe` | arm64 | System tray helper |
| `madmail-windows-amd64-setup.exe` | x64 | Inno Setup wizard |
| `madmail-windows-arm64-setup.exe` | arm64 | Inno Setup wizard |

## Installer (Inno Setup)

**Requires:** [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`ISCC.exe`) on a Windows host, plus pre-built exes under `build/`.

```powershell
# From repo root on Windows, after building binaries:
make build-windows-amd64   # or build natively / CI artifacts
.\packaging\windows\build-setup.ps1 -Arch amd64
# → build\madmail-windows-amd64-setup.exe

.\packaging\windows\build-setup.ps1 -Arch arm64
# → build\madmail-windows-arm64-setup.exe
```

Or:

```text
iscc /DArch=amd64 packaging\windows\Madmail.iss
iscc /DArch=arm64 packaging\windows\Madmail.iss
```

Stable releases package the verified published server and tray, then upload only the installer. Unsigned testing prereleases are a separate path: `build-setup.ps1 -Arch amd64 -RequireTray -Testing -Version X.Y.Z` writes `build/UNSTABLE.txt` and passes `/DTestingBuild=1`, which names the wizard `Madmail TESTING`. The stable workflow does not pass `-Testing`. Inno Setup 6 produces an x86 setup launcher; the packaged server and tray are still amd64.

Testing setup is only for a fresh disposable Windows VM. It uses a different Inno application id and `Program Files\MadmailTesting`, and it does not reuse a previous install directory. The server and tray still use the production service name `Madmail`, `ProgramData\Madmail`, and the `MadmailTray` autostart value. Setup stops before copying files when a stable uninstall entry or any of those shared resources is already present. A second run on the same VM is refused for the same reason. Stable setup keeps its original application id, service, directories, and autostart. The wizard still does not add an iroh-relay install task. A server built with a relay embedded carries that relay inside the server binary.

Pull-request CI compiles this testing installer from the Windows server and tray built in that run. It starts the installer only on the GitHub-hosted runner, with synthetic stable markers, `/VERYSILENT`, `/SUPPRESSMSGBOXES`, and a timeout, and it requires setup to stop before copying files. The refusal uses `SuppressibleMsgBox`, because a plain `MsgBox` is not suppressed by that command. It does not install on a maintainer machine. The publication job does not run the installer.

### Wizard flow

1. License (AGPL summary)  
2. **Deployment mode** — local / public IP / domain  
3. **Identity** — IP or hostname  
4. **TLS** — self-signed or Let's Encrypt  
5. ACME email (if LE)  
6. Language + optional Shadowsocks / TURN for calls (Iroh omitted until `iroh-relay.exe` is packaged)  
7. Install directory + tasks (firewall, start service, tray autostart)  
8. DNS checklist (domain mode)  
9. Post-install: `madmail install … --install-service [--start-service] [--firewall]`  
10. Optional: tray autostart + launch tray  

### Silent / unattended

Inno supports `/VERYSILENT /SUPPRESSMSGBOXES`. Wizard defaults are used unless you extend `[Setup]` with custom `/MODE=` parsing later. Recommended unattended path for automation:

```text
madmail.exe install --simple --ip 127.0.0.1 --tls-mode self_signed ^
  --config-dir "%ProgramData%\Madmail\config" ^
  --state-dir "%ProgramData%\Madmail\data" ^
  --install-service --start-service --firewall
```

### Uninstall

Add/Remove Programs prompts:

| Choice | Effect |
|--------|--------|
| **Yes** | Remove **`%ProgramData%\Madmail`** (config, certs, mail, `install.log`) |
| **No** | Keep ProgramData (mail/config survive; service + Program Files removed) |
| **Cancel** | Abort uninstall |

Then runs `madmail uninstall --force --keep-binary` (plus `--keep-data --keep-config` if you chose No), removes tray autostart, and deletes Program Files. After a wipe choice, Inno also `DelTree`s any leftover ProgramData files.

Silent uninstall (`/VERYSILENT`) **keeps** ProgramData (no prompt).

CLI examples:

```text
# Full wipe ProgramData
madmail uninstall --force --keep-binary --config … --state-dir …

# Keep mail + config
madmail uninstall --force --keep-data --keep-config --keep-binary --config … --state-dir …
```

## Build binaries (no publish)

From the repo root:

```bash
# Both arches when toolchains allow (arm64 may skip on plain Linux)
make build-windows

# Or:
./scripts/build-windows.sh amd64
./scripts/build-windows.sh arm64
./scripts/build-windows.sh all
```

### amd64 (Linux cross)

Requires `mingw-w64` (`x86_64-w64-mingw32-gcc`):

```bash
make build-windows-amd64
# → build/madmail-windows-amd64.exe
# → build/madmail-tray-windows-amd64.exe (may fail if tray deps need a Windows host)
```

### arm64

Preferred: **Windows** with VS arm64 toolset:

```powershell
rustup target add aarch64-pc-windows-msvc
cargo build -p chatmail -p madmail-tray --release --target aarch64-pc-windows-msvc
# copy *.exe to build/
```

Optional on Linux: [`cargo-xwin`](https://github.com/rust-cross/cargo-xwin):

```bash
cargo install cargo-xwin
./scripts/build-windows.sh arm64
```

Until arm64 CI runners or cargo-xwin are available, **compile-only** checks and the manual lab checklist (epic #103 L6/L8) gate arm64 claims.

## Default install layout

| Item | Path |
|------|------|
| Binary | `C:\Program Files\Madmail\madmail.exe` |
| Tray | `C:\Program Files\Madmail\madmail-tray.exe` |
| Config | `%ProgramData%\Madmail\config\` |
| State | `%ProgramData%\Madmail\data\` |
| Custom public HTML (optional) | `%ProgramData%\Madmail\www\` (`www_dir` via `html-serve`) |
| Service | `Madmail` |

## Related CLI

```text
madmail install --simple --ip … --install-service --start-service --firewall
madmail service install|start|stop|status
madmail firewall apply|remove
madmail admin-token
madmail html-export %ProgramData%\Madmail\www
madmail html-serve %ProgramData%\Madmail\www
madmail-tray --smoke-exit
madmail-tray status | token
madmail-tray install-autostart
```

### Custom public HTML pages

Same as Linux: `www_dir` + `html-export` / `html-serve`. On Windows, put the tree under ProgramData (LocalSystem can read it), then restart the service.

Full steps: [Customizing HTML pages](../../docs/project/user-guide/17-customizing-html-pages.md#windows).

### Admin API vs admin web UI

| Surface | Windows packaging status |
|---------|--------------------------|
| `POST /api/admin` + bearer token | Supported (service running) |
| Embedded SPA at `/admin` | **Not** shipped in current Windows CI smoke builds or the stable installer (stub / disabled). Unsigned `Madmail TESTING` prerelease servers embed it |
| Tray “Open admin UI” | **Removed** — no SPA; use token + CLI/API |

Token file: `%ProgramData%\Madmail\data\admin_token`.  
Do not open `/api/admin` in a browser (GET → **405**).

### Installer options (wizard)

- **Shadowsocks** — optional (default on).
- **TURN** (Delta Chat audio/video) — optional (default **on**). Opens UDP/TCP **3478** and UDP **49152–65535** when the firewall task is selected. Uncheck and pass CLI `--no-turn` to disable call relay.
- **Iroh** — **not** offered in the stable or testing installer; enabling it can break service boot, and `madmail iroh install|enable` refuse on Windows. Testing prerelease servers embed `iroh-relay.exe`, but Iroh stays off there too.
- Prefer **self-signed** in the lab if port **80** / ACME is not ready; **Let's Encrypt** (public IP or domain) needs inbound TCP 80 during install.

After install, verify TURN firewall rules if calls fail:

```powershell
Get-NetFirewallRule -DisplayName "Madmail*TURN*" | Format-Table DisplayName, Enabled
# Manual repair (elevated), if needed:
# madmail firewall apply --turn
```

`firewall apply --turn` opens the relay range from `turn_relay_port_min` / `turn_relay_port_max` in the config file, or 49152–65535 when they are not set. Run it again after changing that range. It does not read a range set in the database through the admin API or dashboard; open that range by hand. See [`firewall`](../../docs/guide/cli/firewall.md).

## CI

GitHub Actions workflow [`.github/workflows/windows.yml`](../../.github/workflows/windows.yml):

| Trigger | Jobs |
|---------|------|
| **Push to `main`** (merge) | Linux Windows-crate tests, amd64 smoke, arm64 compile |
| **PR to `main`** (Windows-related paths) | Same as main push |
| **Stable GitHub Release** published | Inno setup only. Smoke tests do not run and do not gate it. Packaging scripts come from the default branch. The signed server and the tray are the assets already on that release. The job uploads only `madmail-windows-amd64-setup.exe`. Unstable prereleases skip this job. |
| **`workflow_dispatch`** | Same as main push (validate only; no Release upload) |

| Job | Purpose |
|-----|---------|
| `linux-windows-crates` | Unit tests for tray / service / firewall / packaging file presence |
| `windows-amd64-smoke` | MSVC build, tray smoke, service status, local self-signed install |
| `windows-arm64-compile` | `cargo check` for `aarch64-pc-windows-msvc` (server + tray); **not** on Release |
| `windows-amd64-setup` | Stable release only. Uses current default-branch tooling to verify the published signed server, stage the published tray, and build the Inno installer. |

**Installer upload** (stable release only):

| File | Notes |
|------|--------|
| `madmail-windows-amd64-setup.exe` | Uploaded when the release does not already have it. An identical file is left in place. A different published installer fails the job. |

The portable `madmail-windows-amd64.exe` and `madmail-tray-windows-amd64.exe` are inputs. The job downloads both from the stable release. It checks the server Ed25519 trailer and `madmail version`, and it checks a published tray digest or `SHA256SUMS` line when the release has one. A tray checksum does not prove which commit built the tray. The stable compile passes `-RequireTray`, so Inno Setup fails if that file is missing. The job does not rebuild either executable, does not take them from the smoke-test artifact, and does not upload them again.

A local `build-setup.ps1` run still treats the tray as optional. Pass `-RequireTray` to fail when `build/madmail-tray-windows-amd64.exe` is absent.

Unstable prereleases do not run this job. Their unsigned Windows binary is attached by the testing prerelease workflow. Manual sign-off: [MANUAL-CHECKLIST.md](./MANUAL-CHECKLIST.md). Release channels: [release automation](../../docs/TDD/release-automation.md).

### Windows Defender, SmartScreen, and UAC

CI- and tag-built `setup.exe` files are **unsigned** (no Authenticode). That is expected for this open-source project. The stable installer copies in the Ed25519-signed production executable; Authenticode is a separate signature and is not added here.

| Prompt / alert | What it is | What to do |
|----------------|------------|------------|
| **UAC** — “Do you want to allow this app to make changes…?” | Installer and service registration need **Administrator** | Choose **Yes**. Prefer right-click setup → **Run as administrator**. |
| **SmartScreen** — “Windows protected your PC” / unknown publisher | Unsigned binary; SmartScreen has no publisher reputation | **More info** → **Run anyway** (only for builds you trust from this repo’s Actions/releases). |
| **Defender** — **Trojan:Win32/Bearfoos** (or similar ML) | Heuristic false positive on unsigned CI PE files | See workarounds below. Not a known real infection for official Madmail artifacts. |
| Installer **elevated** but configure fails | Often LE/TLS or missing elevation earlier | See `%ProgramData%\Madmail\install.log` |

**Defender / quarantine workarounds (lab and self-hosted):**

1. **Exclusions** for `C:\Program Files\Madmail`, `%ProgramData%\Madmail`, and the folder where you download `setup.exe` (while installing).  
2. **Protection history** → restore the file if Defender quarantined it mid-install.  
3. If setup is blocked, copy **`madmail.exe`** from the CI artifact and run elevated `madmail install …`.  
4. Prefer builds from this repository’s **GitHub Actions** (or a known mirror), not random re-uploads.  

There is no free public Authenticode path for this project; stay on the notice above rather than expecting signed SmartScreen trust.

If the tray says the service does not exist (error 1060), register it manually (elevated):

```powershell
& "C:\Program Files\Madmail\madmail.exe" `
  --config "$env:ProgramData\Madmail\config\madmail.conf" `
  --state-dir "$env:ProgramData\Madmail\data" `
  service install --start
```

Configure log (when installed via setup): `%ProgramData%\Madmail\install.log`.

## Local full E2E (Vagrant + libvirt)

Optional **release testing** on a Windows VM (not a GHA replacement): install, service, firewall, and **full mail path** (create users, SMTP submit, IMAP receive both directions).

→ **[vagrant/README.md](./vagrant/README.md)**

```bash
make build-windows-amd64
make windows-vagrant-up          # vagrant up --provider=libvirt
make windows-vagrant-e2e         # re-run mail E2E after binary updates
```
