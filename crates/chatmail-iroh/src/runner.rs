// Copyright (C) 2026 themadorg
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Spawn embedded `iroh-relay` subprocess (cmdeploy `iroh-relay.toml` parity).

use std::net::{Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};

/// Options when starting the relay.
#[derive(Debug, Clone)]
pub struct IrohSpawnOpts {
    pub listen: SocketAddr,
    /// Written to `enable_stun` in config (cmdeploy disables STUN when TURN is separate).
    pub enable_stun: bool,
}

impl Default for IrohSpawnOpts {
    fn default() -> Self {
        Self {
            listen: SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 3340),
            enable_stun: false,
        }
    }
}

/// Running iroh-relay child (kept alive until dropped).
pub struct IrohRelayHandle {
    child: Child,
    pub listen: SocketAddr,
    pub config_path: PathBuf,
}

#[cfg(embed_iroh)]
mod iroh_embedded {
    include!(concat!(env!("OUT_DIR"), "/iroh_embedded.rs"));
}

/// Contiguous `madmail-iroh-relay:<version>:<triple>` identity, or `absent`.
pub const IROH_RELAY_IDENTITY: &str = env!("MADMAIL_IROH_RELAY_MARKER");

/// Keep [`IROH_RELAY_IDENTITY`] reachable so the linker retains those bytes.
pub fn retain_iroh_identity() {
    let marker = IROH_RELAY_IDENTITY;
    if std::hint::black_box(marker.as_ptr()).is_null() {
        std::process::abort();
    }
}

/// Embedded release tag (e.g. `v0.35.0`).
pub fn embedded_version() -> Option<&'static str> {
    #[cfg(embed_iroh)]
    {
        Some(iroh_embedded::IROH_RELAY_VERSION)
    }
    #[cfg(not(embed_iroh))]
    {
        None
    }
}

#[cfg(embed_iroh)]
fn materialize_embedded_binary(state_dir: &Path) -> Result<PathBuf> {
    let dest = state_dir.join("iroh-relay");
    if dest.is_file() {
        return Ok(dest);
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    std::fs::write(&dest, iroh_embedded::IROH_RELAY_BYTES)
        .with_context(|| format!("write {}", dest.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("chmod {}", dest.display()))?;
    }
    Ok(dest)
}

/// Resolve binary: `CHATMAIL_IROH_RELAY_PATH` env, `{state_dir}/iroh-relay`, embed extract, then PATH.
pub fn resolve_binary(state_dir: &Path) -> Result<PathBuf> {
    if let Ok(p) = std::env::var("CHATMAIL_IROH_RELAY_PATH") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Ok(p);
        }
    }
    let state_path = state_dir.join("iroh-relay");
    if state_path.is_file() {
        return Ok(state_path);
    }
    #[cfg(embed_iroh)]
    {
        materialize_embedded_binary(state_dir)
    }
    #[cfg(not(embed_iroh))]
    {
        Ok(PathBuf::from("iroh-relay"))
    }
}

/// Write config and spawn `iroh-relay --config-path`.
pub async fn spawn_iroh_relay(state_dir: &Path, opts: IrohSpawnOpts) -> Result<IrohRelayHandle> {
    retain_iroh_identity();
    let binary = resolve_binary(state_dir)?;
    let config_path = state_dir.join("iroh-relay.toml");
    write_config(&config_path, &opts).await?;

    let mut cmd = Command::new(&binary);
    cmd.arg("--config-path").arg(&config_path);
    cmd.kill_on_drop(true);
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::piped());

    let child = cmd
        .spawn()
        .with_context(|| format!("spawn iroh-relay ({})", binary.display()))?;

    tracing::info!(
        binary = %binary.display(),
        listen = %opts.listen,
        version = embedded_version().unwrap_or("unknown"),
        "iroh-relay started"
    );

    Ok(IrohRelayHandle {
        child,
        listen: opts.listen,
        config_path,
    })
}

async fn write_config(path: &Path, opts: &IrohSpawnOpts) -> Result<()> {
    let bind = format!("[{}]:{}", opts.listen.ip(), opts.listen.port());
    let body = format!(
        r#"enable_relay = true
http_bind_addr = "{bind}"

# cmdeploy / madmail: dedicated TURN handles STUN; iroh-relay 0.35 optional STUN off
enable_stun = {enable_stun}

enable_metrics = false
metrics_bind_addr = "127.0.0.1:9092"
"#,
        enable_stun = if opts.enable_stun { "true" } else { "false" },
    );
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.ok();
    }
    let mut f = tokio::fs::File::create(path)
        .await
        .with_context(|| format!("write {}", path.display()))?;
    f.write_all(body.as_bytes()).await?;
    f.flush().await?;
    Ok(())
}

impl IrohRelayHandle {
    /// Stop the relay and release the listen port (used on admin disable / soft reload).
    pub async fn shutdown(mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

impl Drop for IrohRelayHandle {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    fn stub(state_dir: &Path, body: &str) -> PathBuf {
        let p = state_dir.join("iroh-relay");
        write_executable(&p, &format!("#!/bin/sh\n{body}\n"));
        p
    }

    /// Write an executable stub without holding a write handle in this process.
    ///
    /// A test thread that forks while this process has the file open for writing
    /// passes the handle to its child until that child execs, and running the stub
    /// in that window fails with ETXTBSY ("Text file busy"). A `sh` child does the
    /// write here, so this process never has the file open.
    fn write_executable(path: &Path, contents: &str) {
        use std::io::Write;
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "/bin/cat > \"$1\" && /bin/chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(contents.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success(), "write {}", path.display());
    }

    #[test]
    fn binary_in_state_dir_wins_over_path_lookup() {
        let dir = tempfile::tempdir().unwrap();
        if std::env::var_os("CHATMAIL_IROH_RELAY_PATH").is_none() && !cfg!(embed_iroh) {
            assert_eq!(
                resolve_binary(dir.path()).unwrap(),
                PathBuf::from("iroh-relay")
            );
        }
        let p = stub(dir.path(), "exit 0");
        assert_eq!(resolve_binary(dir.path()).unwrap(), p);
    }

    #[tokio::test]
    async fn spawn_writes_config_and_shutdown_stops_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let args = dir.path().join("args");
        stub(
            dir.path(),
            &format!("echo \"$@\" > {}\nexec /bin/sleep 30", args.display()),
        );
        let opts = IrohSpawnOpts {
            listen: "127.0.0.1:3340".parse().unwrap(),
            enable_stun: true,
        };
        let handle = spawn_iroh_relay(dir.path(), opts).await.unwrap();
        assert_eq!(handle.listen.port(), 3340);
        let config = std::fs::read_to_string(&handle.config_path).unwrap();
        assert!(
            config.contains("http_bind_addr = \"[127.0.0.1]:3340\""),
            "{config}"
        );
        assert!(config.contains("enable_stun = true"), "{config}");

        for _ in 0..100 {
            if args.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let argv = std::fs::read_to_string(&args).unwrap();
        assert!(argv.contains("--config-path"), "{argv}");
        assert!(argv.contains("iroh-relay.toml"), "{argv}");
        tokio::time::timeout(Duration::from_secs(5), handle.shutdown())
            .await
            .expect("shutdown waits for the killed child");

        // The default options bind [::]:3340 with STUN off; dropping the
        // handle kills the child too.
        assert_eq!(IrohSpawnOpts::default().listen.port(), 3340);
        let handle = spawn_iroh_relay(dir.path(), IrohSpawnOpts::default())
            .await
            .unwrap();
        let config = std::fs::read_to_string(&handle.config_path).unwrap();
        assert!(
            config.contains("http_bind_addr = \"[::]:3340\""),
            "{config}"
        );
        assert!(config.contains("enable_stun = false"), "{config}");
        drop(handle);
    }

    #[tokio::test]
    async fn spawn_reports_a_binary_that_cannot_run() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("iroh-relay");
        std::fs::write(&p, "not executable").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = spawn_iroh_relay(dir.path(), IrohSpawnOpts::default())
            .await
            .err()
            .unwrap();
        assert!(format!("{err:#}").contains("spawn iroh-relay"), "{err:#}");
        assert!(embedded_version().is_none() || cfg!(embed_iroh));
    }
}
