// Copyright (C) 2026 themadorg
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Service status and process helpers for the tray.

use std::path::Path;
use std::process::Command;

use crate::paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceState {
    Running,
    Stopped,
    /// Windows SCM: service name not registered (sc error 1060).
    #[cfg_attr(not(windows), allow(dead_code))]
    NotInstalled,
    Unknown(String),
    Unavailable,
}

impl ServiceState {
    pub fn as_str(&self) -> &str {
        match self {
            ServiceState::Running => "Running",
            ServiceState::Stopped => "Stopped",
            ServiceState::NotInstalled => "NotInstalled",
            ServiceState::Unknown(s) => s.as_str(),
            ServiceState::Unavailable => "Unavailable",
        }
    }
}

/// Query Windows SCM or systemd for Madmail service state.
pub fn query_service_state(service_name: &str) -> ServiceState {
    #[cfg(windows)]
    {
        let output = Command::new("sc").args(["query", service_name]).output();
        match output {
            Ok(o) if o.status.success() => {
                let stdout = String::from_utf8_lossy(&o.stdout);
                for line in stdout.lines() {
                    let line = line.trim();
                    if line.starts_with("STATE") {
                        let state = line
                            .split_whitespace()
                            .last()
                            .unwrap_or("UNKNOWN")
                            .to_string();
                        return match state.to_ascii_uppercase().as_str() {
                            "RUNNING" => ServiceState::Running,
                            "STOPPED" => ServiceState::Stopped,
                            other => ServiceState::Unknown(other.to_string()),
                        };
                    }
                }
                ServiceState::Unknown("UNKNOWN".into())
            }
            Ok(o) => {
                let combined = format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
                if combined.contains("1060")
                    || combined.to_ascii_lowercase().contains("does not exist")
                {
                    ServiceState::NotInstalled
                } else {
                    ServiceState::Stopped
                }
            }
            Err(_) => ServiceState::Unavailable,
        }
    }
    #[cfg(not(windows))]
    {
        let output = Command::new("systemctl")
            .args(["is-active", service_name])
            .output();
        match output {
            Ok(o) => {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                match s.as_str() {
                    "active" => ServiceState::Running,
                    "inactive" | "failed" => ServiceState::Stopped,
                    "" => ServiceState::Unavailable,
                    other => ServiceState::Unknown(other.to_string()),
                }
            }
            Err(_) => ServiceState::Unavailable,
        }
    }
}

/// Run `madmail service <action>`. On Windows, if the service is not installed and
/// `action` is `start`, register it first (`service install --start`).
pub fn run_madmail_service(
    madmail: &Path,
    config: &Path,
    state_dir: &Path,
    action: &str,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        if action == "start" {
            match query_service_state("Madmail") {
                ServiceState::NotInstalled => {
                    return run_madmail_args(
                        madmail,
                        config,
                        state_dir,
                        &["service", "install", "--start"],
                    );
                }
                _ => {}
            }
        }
    }
    run_madmail_args(madmail, config, state_dir, &["service", action])
}

fn run_madmail_args(
    madmail: &Path,
    config: &Path,
    state_dir: &Path,
    extra: &[&str],
) -> Result<(), String> {
    let mut cmd = Command::new(madmail);
    cmd.arg("--config")
        .arg(config)
        .arg("--state-dir")
        .arg(state_dir)
        .args(extra);
    // Avoid flashing a console window when launched from the tray.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let status = cmd.status().map_err(|e| format!("spawn madmail: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "madmail {} exit {:?}",
            extra.join(" "),
            status.code()
        ))
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn open_path(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| format!("explorer: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("xdg-open: {e}"))?;
        Ok(())
    }
}

/// Snapshot used by `--smoke-exit` and tray status label.
#[derive(Debug)]
pub struct SmokeReport {
    pub config: String,
    pub state_dir: String,
    pub config_exists: bool,
    pub state_exists: bool,
    pub token_present: bool,
    pub service: ServiceState,
    pub admin_url: String,
    pub madmail: String,
}

pub fn smoke_report(config: &Path, state_dir: &Path, service_name: &str) -> SmokeReport {
    SmokeReport {
        config: config.display().to_string(),
        state_dir: state_dir.display().to_string(),
        config_exists: config.is_file(),
        state_exists: state_dir.is_dir(),
        token_present: paths::read_admin_token(state_dir).is_some(),
        service: query_service_state(service_name),
        admin_url: paths::admin_api_url(config),
        madmail: paths::madmail_binary().display().to_string(),
    }
}

pub fn print_smoke_report(r: &SmokeReport) {
    println!("madmail-tray smoke");
    println!("  config:     {} (exists={})", r.config, r.config_exists);
    println!("  state_dir:  {} (exists={})", r.state_dir, r.state_exists);
    println!("  admin_token present: {}", r.token_present);
    println!("  service:    {}", r.service.as_str());
    println!("  admin_url:  {}", r.admin_url);
    println!("  madmail:    {}", r.madmail);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_report_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("nope.conf");
        let r = smoke_report(&cfg, dir.path(), "Madmail");
        assert!(!r.config_exists);
        assert!(r.state_exists);
        assert!(!r.token_present);
        assert!(r.admin_url.contains("127.0.0.1"));
    }

    #[test]
    fn state_labels() {
        assert_eq!(ServiceState::Running.as_str(), "Running");
        assert_eq!(ServiceState::Stopped.as_str(), "Stopped");
        assert_eq!(ServiceState::NotInstalled.as_str(), "NotInstalled");
        assert_eq!(ServiceState::Unavailable.as_str(), "Unavailable");
        assert_eq!(
            ServiceState::Unknown("activating".into()).as_str(),
            "activating"
        );
    }

    /// Write an executable stub without holding a write handle in this process.
    ///
    /// A test thread that forks while this process has the file open for writing
    /// passes the handle to its child until that child execs, and running the stub
    /// in that window fails with ETXTBSY ("Text file busy"). A `sh` child does the
    /// write here, so this process never has the file open.
    #[cfg(unix)]
    fn write_executable(path: &std::path::Path, contents: &str) {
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

    #[cfg(unix)]
    #[test]
    fn service_actions_run_madmail_with_config_and_state() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("argv");
        let fake = dir.path().join("madmail");
        write_executable(
            &fake,
            &format!(
                "#!/bin/sh\necho \"$@\" > {}\n[ \"$6\" = stop ] && exit 3\nexit 0\n",
                log.display()
            ),
        );
        let cfg = dir.path().join("m.conf");
        let state = dir.path().join("state");

        run_madmail_service(&fake, &cfg, &state, "start").unwrap();
        let argv = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            argv.trim(),
            format!(
                "--config {} --state-dir {} service start",
                cfg.display(),
                state.display()
            )
        );
        let err = run_madmail_service(&fake, &cfg, &state, "stop").unwrap_err();
        assert!(err.contains("madmail service stop exit Some(3)"), "{err}");
        let err =
            run_madmail_service(&dir.path().join("missing"), &cfg, &state, "start").unwrap_err();
        assert!(err.contains("spawn madmail"), "{err}");
    }

    #[test]
    fn smoke_report_reads_the_layout() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("admin_token"), "tok\n").unwrap();
        let r = smoke_report(
            &dir.path().join("none.conf"),
            dir.path(),
            "madmail-test-unit",
        );
        assert!(!r.config_exists);
        assert!(r.state_exists);
        assert!(r.token_present);
        assert_eq!(r.admin_url, "http://127.0.0.1:8080/api/admin");
        print_smoke_report(&r);
    }
}
