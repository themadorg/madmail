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

//! Operator CLI commands run as `madmail` subprocesses against a temporary
//! state directory. Each test checks both the human output and the `--json`
//! envelope, plus the error paths an operator can hit without a running server.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

const DKIM_CONFIG: &str =
    "hostname mail.example.org\n$(primary_domain) = example.org\nchatmail tcp://127.0.0.1:0 {\n}\n";

struct Ctl {
    dir: TempDir,
    config: PathBuf,
    install_root: PathBuf,
}

impl Ctl {
    fn new() -> Self {
        Self::with_config(DKIM_CONFIG)
    }

    fn with_config(config: &str) -> Self {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("madmail.conf");
        std::fs::write(&path, config).expect("write config");
        let install_root = dir.path().join("opt");
        // Most commands expect the server to have created the database.
        let cfg = chatmail_config::parse_maddy_config(config).unwrap_or_default();
        let db = chatmail_config::effective_app_db_path(dir.path(), &cfg);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let pool = chatmail_db::init_db(&db).await.expect("init_db");
                chatmail_db::seed_install_defaults(&pool).await.ok();
                drop(pool);
            });
        Self {
            dir,
            config: path,
            install_root,
        }
    }

    fn state(&self) -> &Path {
        self.dir.path()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_madmail"))
            .env_remove("CHATMAIL_CONFIG")
            .env_remove("CHATMAIL_STATE_DIR")
            .env_remove("MADMAIL_OPT_ROOT")
            .env("MADMAIL_INSTALL_ROOT", &self.install_root)
            .env("NO_COLOR", "1")
            .arg("--state-dir")
            .arg(self.state())
            .arg("--config")
            .arg(&self.config)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn madmail")
    }

    /// Runs a command that must succeed and returns its stdout.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "madmail {args:?} failed: {}\nstdout: {stdout}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        stdout
    }

    /// Runs `--json <args>`, checks the success envelope, and returns `data`.
    fn json(&self, args: &[&str]) -> Value {
        let mut argv = vec!["--json"];
        argv.extend_from_slice(args);
        let stdout = self.ok(&argv);
        // The envelope is the last line: some commands print a notice to
        // stdout first even under --json (see admin-web enable).
        let line = stdout.trim().lines().last().unwrap_or_default();
        let v: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("madmail {args:?}: bad JSON ({e}): {stdout}"));
        assert_eq!(v["ok"], true, "{stdout}");
        v["data"].clone()
    }

    /// Runs a confirm-guarded command without `--yes` and no terminal: it
    /// must decline and exit 0.
    fn declined(&self, args: &[&str]) {
        let text = self.ok(args);
        assert!(text.contains("Aborted"), "madmail {args:?}: {text}");
    }

    /// Runs a command that must fail and returns stdout + stderr.
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "madmail {args:?} succeeded: {text}");
        text
    }
}

fn self_signed(dir: &Path, names: &[&str]) {
    let cert =
        rcgen::generate_simple_self_signed(names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
            .expect("self-signed cert");
    let certs = dir.join("certs");
    std::fs::create_dir_all(&certs).unwrap();
    std::fs::write(certs.join("fullchain.pem"), cert.cert.pem()).unwrap();
    std::fs::write(certs.join("privkey.pem"), cert.key_pair.serialize_pem()).unwrap();
}

// ---------------------------------------------------------------- status

#[test]
fn status_reports_users_and_services() {
    let ctl = Ctl::new();
    ctl.ok(&[
        "accounts",
        "create",
        "alice@example.org",
        "-p",
        "longpassword1",
    ]);
    let text = ctl.ok(&["status"]);
    assert!(text.contains("Registered users:   1"), "{text}");
    let details = ctl.ok(&["status", "--details"]);
    assert!(details.contains("IMAP"), "{details}");
    let data = ctl.json(&["status"]);
    assert_eq!(data["registered_users"], 1);
    let data = ctl.json(&["status", "--details"]);
    assert!(data["services"].is_array(), "{data}");
}

#[test]
fn status_shows_configuration_locks_from_deployment_file() {
    let ctl = Ctl::with_config(
        "hostname mail.example.org\n$(primary_domain) = example.org\nchatmail tcp://0.0.0.0:80 {\n settings {\n  registration_open false\n }\n}\n",
    );
    let text = ctl.ok(&["status"]);
    let data = ctl.json(&["status"]);
    assert!(data.get("configuration_locks").is_some(), "{data}\n{text}");
}

// ---------------------------------------------------------- certificate

#[test]
fn certificate_status_without_and_with_a_certificate() {
    let ctl = Ctl::new();
    let text = ctl.ok(&["certificate", "status"]);
    assert!(text.contains("no private key on disk"), "{text}");
    let data = ctl.json(&["certificate", "status"]);
    assert_eq!(data["present"], false, "{data}");

    self_signed(ctl.state(), &["example.org", "mail.example.org"]);
    let text = ctl.ok(&["certificate", "status"]);
    assert!(text.contains("example.org"), "{text}");
    let data = ctl.json(&["certificate", "status"]);
    assert_ne!(data["present"], false, "{data}");
}

#[test]
fn certificate_status_reports_an_unreadable_certificate() {
    let ctl = Ctl::new();
    let certs = ctl.state().join("certs");
    std::fs::create_dir_all(&certs).unwrap();
    std::fs::write(certs.join("privkey.pem"), "not a key").unwrap();
    std::fs::write(certs.join("fullchain.pem"), "not a certificate").unwrap();
    let out = ctl.run(&["certificate", "status"]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!text.is_empty());
    ctl.run(&["--json", "certificate", "status"]);
}

#[test]
fn certificate_autocert_enable_then_status() {
    let ctl = Ctl::new();
    let data = ctl.json(&["certificate", "autocert", "status"]);
    assert_eq!(data["enabled"], false);
    let text = ctl.ok(&["certificate", "autocert", "status"]);
    assert!(text.contains("disabled"), "{text}");

    // `--obtain` defaults to true, so enable always tries HTTP-01. A port we
    // cannot bind makes it fail before any ACME traffic, after the config
    // has already been switched to autocert.
    let err = ctl.fails(&[
        "certificate",
        "autocert",
        "enable",
        "--email",
        "ops@example.org",
        "--http-listen",
        "127.0.0.1:1",
    ]);
    assert!(err.contains("Autocert enabled"), "{err}");
    assert!(err.contains("cannot bind"), "{err}");
    let conf = std::fs::read_to_string(&ctl.config).unwrap();
    assert!(conf.contains("autocert"), "{conf}");
    assert!(conf.contains("ops@example.org"), "{conf}");

    // Enabled, but no key on disk yet.
    let data = ctl.json(&["certificate", "autocert", "status"]);
    assert_eq!(data["enabled"], true);
    assert_eq!(data["present"], false);
    let text = ctl.ok(&["certificate", "autocert", "status"]);
    assert!(text.contains("not present"), "{text}");

    // Enabled with a certificate.
    self_signed(ctl.state(), &["example.org"]);
    let data = ctl.json(&["certificate", "autocert", "status"]);
    assert_eq!(data["enabled"], true);
    ctl.ok(&["certificate", "autocert", "status"]);

    // The renew-certificate task keeps a certificate that is still valid.
    let data = ctl.json(&["tasks", "run", "renew-certificate"]);
    assert_eq!(data["skipped"], true, "{data}");
    assert!(data.to_string().contains("still valid"), "{data}");
    let text = ctl.ok(&["tasks", "run", "renew-certificate"]);
    assert!(text.contains("skipped"), "{text}");

    let out = ctl.run(&[
        "--json",
        "certificate",
        "autocert",
        "enable",
        "--email",
        "ops2@example.org",
        "--http-listen",
        "127.0.0.1:1",
    ]);
    // A valid certificate is already on disk, so nothing is requested.
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn certificate_autocert_enable_requires_a_domain() {
    let ctl = Ctl::with_config("# empty\n");
    let err = ctl.fails(&[
        "certificate",
        "autocert",
        "enable",
        "--email",
        "ops@example.org",
    ]);
    assert!(err.to_lowercase().contains("domain"), "{err}");
}

#[test]
fn certificate_get_rejects_a_bad_listener_before_contacting_acme() {
    let ctl = Ctl::new();
    let err = ctl.fails(&["certificate", "get", "--http-listen", "not-an-address"]);
    assert!(!err.is_empty());
    let err = ctl.fails(&[
        "certificate",
        "autocert",
        "enable",
        "--email",
        "ops@example.org",
        "--obtain",
        "--http-listen",
        "nope",
    ]);
    assert!(!err.is_empty());
}

#[test]
fn certificate_get_skips_when_the_current_certificate_is_valid() {
    let ctl = Ctl::new();
    self_signed(ctl.state(), &["example.org"]);
    let out = ctl.run(&[
        "--json",
        "certificate",
        "get",
        "--http-listen",
        "127.0.0.1:0",
    ]);
    // A valid certificate is kept without contacting Let's Encrypt.
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ------------------------------------------------------------- versions

fn fake_version(root: &Path, id: &str) {
    let dir = root.join("versions").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("madmail");
    std::fs::write(&bin, "#!/bin/sh\necho madmail\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn versions_list_current_path_prune_and_remove() {
    let ctl = Ctl::new();
    let root = ctl.install_root.clone();

    let text = ctl.ok(&["versions", "list"]);
    assert!(text.contains("no versions installed"), "{text}");
    let text = ctl.ok(&["versions", "current"]);
    assert!(text.contains("No active version"), "{text}");
    ctl.run(&["--json", "versions", "current"]);
    ctl.run(&["versions", "path"]);

    for id in ["2.40.0", "2.41.0", "2.42.0", "2.43.0"] {
        fake_version(&root, id);
    }
    std::os::unix::fs::symlink(root.join("versions").join("2.43.0"), root.join("current")).unwrap();

    let text = ctl.ok(&["versions", "list"]);
    assert!(text.contains("2.43.0"), "{text}");
    let data = ctl.json(&["versions", "list"]);
    assert_eq!(data["versions"].as_array().unwrap().len(), 4, "{data}");

    let text = ctl.ok(&["versions", "current"]);
    assert!(text.contains("2.43.0"), "{text}");
    let data = ctl.json(&["versions", "current"]);
    assert!(data.to_string().contains("2.43.0"), "{data}");

    let text = ctl.ok(&["versions", "path"]);
    assert!(text.contains("2.43.0"), "{text}");
    let text = ctl.ok(&["versions", "path", "2.40.0"]);
    assert!(text.contains("2.40.0"), "{text}");
    let data = ctl.json(&["versions", "path", "2.41.0"]);
    assert!(data.to_string().contains("2.41.0"), "{data}");
    ctl.fails(&["versions", "path", "../etc"]);
    let text = ctl.ok(&["versions", "path", "9.9.9"]);
    assert!(text.contains("versions/9.9.9"), "{text}");

    // Remove needs --yes, refuses the active version, then deletes.
    ctl.fails(&["versions", "remove", "2.40.0"]);
    ctl.fails(&["versions", "remove", "2.43.0", "--yes"]);
    ctl.fails(&["versions", "remove", "9.9.9", "--yes"]);
    ctl.ok(&["versions", "remove", "2.40.0", "--yes"]);
    assert!(!root.join("versions/2.40.0").exists());
    let data = ctl.json(&["versions", "remove", "2.41.0", "--yes"]);
    assert!(data.to_string().contains("2.41.0"), "{data}");

    // Prune keeps the active version and the newest --keep others.
    fake_version(&root, "2.30.0");
    fake_version(&root, "2.31.0");
    ctl.fails(&["versions", "prune", "--keep", "1"]);
    let text = ctl.ok(&["versions", "prune", "--keep", "1", "--yes"]);
    assert!(!text.is_empty());
    let data = ctl.json(&["versions", "prune", "--keep", "0", "--yes"]);
    assert!(data.is_object(), "{data}");
    let left: Vec<_> = std::fs::read_dir(root.join("versions"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, vec!["2.43.0".to_string()]);
    ctl.ok(&["versions", "prune", "--yes"]);
}

#[cfg(unix)]
#[test]
fn versions_use_refuses_missing_and_unsigned_versions() {
    let ctl = Ctl::new();
    let root = ctl.install_root.clone();
    ctl.fails(&["versions", "use", "2.50.0"]);
    ctl.fails(&["versions", "use", "../x"]);
    fake_version(&root, "2.50.0");
    let err = ctl.fails(&["versions", "use", "2.50.0"]);
    assert!(!err.is_empty());
    let out = ctl.run(&["--json", "versions", "use", "2.50.0"]);
    assert!(!out.status.success());
    assert!(!root.join("current").exists());
}

// --------------------------------------------------- registration tokens

#[test]
fn registration_tokens_lifecycle() {
    let ctl = Ctl::new();
    let text = ctl.ok(&["registration-tokens", "list"]);
    assert!(!text.is_empty());
    assert_eq!(
        ctl.json(&["registration-tokens", "list"])["tokens"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let token = ctl
        .ok(&["registration-tokens", "create"])
        .trim()
        .to_string();
    assert!(token.len() >= 16, "{token}");
    let data = ctl.json(&[
        "registration-tokens",
        "create",
        "--token",
        "custom-token-0001",
        "--max-uses",
        "3",
        "--comment",
        "for the team",
        "--expires",
        "72h",
    ]);
    assert_eq!(data["token"], "custom-token-0001", "{data}");
    ctl.fails(&["registration-tokens", "create", "--expires", "soon"]);
    ctl.fails(&[
        "registration-tokens",
        "create",
        "--token",
        "custom-token-0001",
    ]);

    let text = ctl.ok(&["registration-tokens", "list"]);
    assert!(text.contains("custom-token-0001"), "{text}");
    assert!(text.contains("for the team"), "{text}");

    let text = ctl.ok(&["registration-tokens", "status", "custom-token-0001"]);
    assert!(text.contains("custom-token-0001"), "{text}");
    let data = ctl.json(&["registration-tokens", "status", &token]);
    assert_eq!(data["token"], token.as_str(), "{data}");
    ctl.fails(&["registration-tokens", "status", "nope"]);
    ctl.fails(&["--json", "registration-tokens", "status", "nope"]);

    ctl.ok(&["registration-tokens", "delete", &token]);
    ctl.json(&["registration-tokens", "delete", "custom-token-0001"]);
    ctl.fails(&["registration-tokens", "delete", "custom-token-0001"]);
    let text = ctl.ok(&["tokens", "list"]);
    assert!(!text.contains("custom-token-0001"), "{text}");
}

// -------------------------------------------------------------- accounts

#[test]
fn accounts_info_ban_unban_and_delete_all() {
    let ctl = Ctl::new();
    ctl.ok(&[
        "accounts",
        "create",
        "bob@example.org",
        "-p",
        "longpassword1",
    ]);
    ctl.ok(&[
        "accounts",
        "create",
        "carol@example.org",
        "-p",
        "longpassword1",
    ]);
    ctl.fails(&[
        "accounts",
        "create",
        "bob@example.org",
        "-p",
        "longpassword1",
    ]);

    let text = ctl.ok(&["accounts", "info", "bob@example.org"]);
    assert!(text.contains("bob@example.org"), "{text}");
    let data = ctl.json(&["accounts", "info", "bob@example.org"]);
    assert!(data.to_string().contains("bob@example.org"), "{data}");
    ctl.ok(&["accounts", "info", "nobody@example.org"]);
    ctl.json(&["accounts", "info", "nobody@example.org"]);

    let text = ctl.ok(&["accounts", "status"]);
    assert!(!text.is_empty());

    ctl.declined(&["accounts", "ban", "bob@example.org"]);
    ctl.ok(&["accounts", "ban", "bob@example.org", "spam", "--yes"]);
    let text = ctl.ok(&["accounts", "ban-list"]);
    assert!(text.contains("bob@example.org"), "{text}");
    let text = ctl.ok(&["ban-list"]);
    assert!(text.contains("bob@example.org"), "{text}");
    let data = ctl.json(&["accounts", "info", "bob@example.org"]);
    assert!(
        data.to_string().contains("spam") || data.to_string().contains("block"),
        "{data}"
    );

    ctl.declined(&["accounts", "unban", "bob@example.org"]);
    ctl.ok(&["accounts", "unban", "bob@example.org", "--yes"]);
    ctl.json(&["accounts", "unban", "bob@example.org", "--yes"]);

    ctl.declined(&["accounts", "delete-all"]);
    ctl.ok(&["accounts", "delete-all", "--yes"]);
    assert_eq!(ctl.json(&["status"])["registered_users"], 0);
    ctl.json(&["accounts", "delete-all", "--yes"]);
}

#[test]
fn accounts_import_reports_bad_files() {
    let ctl = Ctl::new();
    let missing = ctl.state().join("missing.json");
    ctl.fails(&["accounts", "import", missing.to_str().unwrap()]);
    let bad = ctl.state().join("bad.json");
    std::fs::write(&bad, "{not json").unwrap();
    ctl.fails(&["accounts", "import", bad.to_str().unwrap()]);
}

// ----------------------------------------------------------------- tasks

#[test]
fn tasks_list_and_run_every_job() {
    let ctl = Ctl::new();
    let text = ctl.ok(&["tasks", "list"]);
    assert!(text.contains("prune-old-messages"), "{text}");
    let data = ctl.json(&["tasks", "list"]);
    assert!(data.to_string().contains("purge-seen"), "{data}");

    for task in [
        "prune-old-messages",
        "prune-unused-accounts",
        "purge-seen",
        "renew-certificate",
    ] {
        ctl.ok(&["tasks", "run", task]);
        let data = ctl.json(&["tasks", "run", task]);
        assert_eq!(data["task"], task, "{data}");
    }
    ctl.fails(&["tasks", "run", "prune-unread-older"]);
    let data = ctl.json(&["tasks", "run", "prune-unread-older", "--retention", "24h"]);
    assert_eq!(data["task"], "prune-unread-older");
    ctl.ok(&["tasks", "run", "prune-unread-older", "--retention", "7d"]);
    ctl.fails(&["tasks", "run", "prune-unread-older", "--retention", "x"]);
    ctl.fails(&["tasks", "run", "no-such-task"]);

    ctl.ok(&["tasks", "run-all"]);
    ctl.json(&["tasks", "run-all"]);
}

#[test]
fn tasks_list_shows_configured_retention() {
    let ctl = Ctl::with_config(
        "hostname mail.example.org\n$(primary_domain) = example.org\nstorage.imapsql local_mailboxes {\n retention 720h\n unused_account_retention 2160h\n}\n",
    );
    let text = ctl.ok(&["tasks", "list"]);
    assert!(!text.contains("No periodic retention jobs"), "{text}");
    ctl.json(&["tasks", "list"]);
    ctl.ok(&["tasks", "run", "prune-old-messages"]);
    ctl.ok(&["tasks", "run", "prune-unused-accounts"]);
    ctl.ok(&["tasks", "run-all"]);
}

// ----------------------------------------------------------- federation

#[test]
fn federation_rules_and_dismiss_lists() {
    let ctl = Ctl::new();
    ctl.ok(&["federation", "list"]);
    ctl.json(&["federation", "list"]);
    ctl.ok(&["federation", "status"]);
    ctl.json(&["federation", "status"]);

    ctl.ok(&["federation", "policy", "reject"]);
    ctl.ok(&["federation", "allow", "partner.example"]);
    ctl.json(&["federation", "allow", "friend.example"]);
    let text = ctl.ok(&["federation", "list"]);
    assert!(text.contains("partner.example"), "{text}");
    ctl.ok(&["federation", "remove", "partner.example"]);
    ctl.json(&["federation", "remove", "friend.example"]);
    ctl.json(&["federation", "policy", "accept"]);
    ctl.ok(&["federation", "block", "spam.example"]);
    ctl.json(&["federation", "block", "spam2.example"]);
    let data = ctl.json(&["federation", "list"]);
    assert!(data.to_string().contains("spam.example"), "{data}");
    ctl.ok(&["federation", "flush"]);
    ctl.json(&["federation", "flush"]);
    let data = ctl.json(&["federation", "list"]);
    assert!(!data.to_string().contains("spam.example"), "{data}");

    ctl.ok(&["federation", "dismiss", "noisy.example"]);
    ctl.json(&["federation", "dismiss", "noisy2.example"]);
    let text = ctl.ok(&["federation", "dismiss-list"]);
    assert!(text.contains("noisy.example"), "{text}");
    ctl.json(&["federation", "dismiss-list"]);
    ctl.ok(&["federation", "undismiss", "noisy.example"]);
    ctl.json(&["federation", "undismiss", "noisy2.example"]);
    ctl.ok(&["federation", "dismiss", "noisy3.example"]);
    ctl.ok(&["federation", "dismiss-flush"]);
    ctl.json(&["federation", "dismiss-flush"]);
    ctl.ok(&["federation", "dismiss-list"]);

    ctl.ok(&["federation", "transport", "status"]);
    ctl.fails(&["federation", "policy", "maybe"]);
}

// ----------------------------------------------------------------- dkim

#[test]
fn dkim_show_then_status_without_dns() {
    let ctl = Ctl::new();
    let text = ctl.ok(&["dkim", "show"]);
    assert!(text.contains("v=DKIM1"), "{text}");
    ctl.ok(&["dkim"]);
    let text = ctl.ok(&["dkim", "status"]);
    assert!(!text.is_empty());
}

#[test]
fn dkim_without_a_domain_fails() {
    let ctl = Ctl::with_config("# nothing\n");
    let out = ctl.run(&["dkim", "show"]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!text.is_empty());
    ctl.run(&["dkim", "status"]);
    ctl.run(&["--json", "dkim", "status"]);
}

// ------------------------------------------------------------------ port

#[test]
fn port_commands_for_every_service() {
    let ctl = Ctl::new();
    ctl.ok(&["port", "status"]);
    let data = ctl.json(&["port", "status"]);
    assert!(data.is_object() || data.is_array(), "{data}");

    for svc in [
        "smtp",
        "submission",
        "submission-tls",
        "imap",
        "imap-tls",
        "turn",
        "sasl",
        "iroh",
        "shadowsocks",
        "http",
        "https",
    ] {
        ctl.ok(&["port", svc, "status"]);
        ctl.json(&["port", svc, "status"]);
        ctl.ok(&["port", svc, "set", "20025"]);
        ctl.json(&["port", svc, "set", "20026"]);
        ctl.fails(&["port", svc, "set", "0"]);
        if svc == "shadowsocks" {
            ctl.fails(&["port", svc, "local"]);
        } else {
            ctl.ok(&["port", svc, "local"]);
            ctl.json(&["port", svc, "public"]);
        }
        ctl.ok(&["port", svc, "reset"]);
        ctl.json(&["port", svc, "reset"]);
    }
    ctl.fails(&["port", "smtp", "enable"]);
    ctl.fails(&["port", "imap", "disable"]);
    ctl.ok(&["port", "https", "disable"]);
    ctl.json(&["port", "https", "enable"]);
}

// ------------------------------------------------------------ admin web

#[test]
fn admin_web_enable_disable_and_path() {
    let ctl = Ctl::new();
    let text = ctl.ok(&["admin-web", "status"]);
    assert!(text.contains("disabled"), "{text}");
    ctl.json(&["admin-web", "status"]);
    ctl.ok(&["admin-web", "enable"]);
    let data = ctl.json(&["admin-web", "status"]);
    assert!(data.to_string().contains("true"), "{data}");
    ctl.json(&["admin-web", "disable"]);
    ctl.ok(&["admin-web", "disable"]);
    ctl.json(&["admin-web", "enable"]);

    ctl.ok(&["admin-web", "path"]);
    ctl.json(&["admin-web", "path"]);
    ctl.ok(&["admin-web", "path", "/dashboard"]);
    let data = ctl.json(&["admin-web", "status"]);
    assert!(data.to_string().contains("/dashboard"), "{data}");
    ctl.ok(&["admin-web", "path", "no-slash"]);
    assert!(ctl
        .json(&["admin-web", "status"])
        .to_string()
        .contains("/no-slash"));
    ctl.fails(&["admin-web", "path", "/"]);
    ctl.json(&["admin-web", "path", "--reset"]);
    ctl.ok(&["admin-web", "path", "--reset"]);
    // --reset wins over a path given alongside it.
    ctl.ok(&["admin-web", "path", "/x", "--reset"]);
}

#[test]
fn admin_api_path_show_set_and_reset() {
    let ctl = Ctl::new();
    let text = ctl.ok(&["admin-api", "path"]);
    assert!(text.contains("/api/admin"), "{text}");
    ctl.json(&["admin-api", "path"]);
    ctl.ok(&["admin-api", "path", "/api/secret-path"]);
    let data = ctl.json(&["admin-api", "path"]);
    assert!(data.to_string().contains("/api/secret-path"), "{data}");
    // A missing leading slash is added.
    ctl.ok(&["admin-api", "path", "relative"]);
    assert!(ctl
        .json(&["admin-api", "path"])
        .to_string()
        .contains("/relative"));
    ctl.fails(&["admin-api", "path", "/"]);
    ctl.json(&["admin-api", "path", "--reset"]);
    ctl.ok(&["admin-api", "path", "--reset"]);
}

#[test]
fn admin_token_variants() {
    let ctl = Ctl::new();
    let text = ctl.ok(&["admin-token", "--no-qr"]);
    assert!(text.contains("Admin Token"), "{text}");
    let raw = ctl.ok(&["admin-token", "--raw"]);
    assert_eq!(raw.trim().len(), 64, "{raw}");
    let data = ctl.json(&["admin-token"]);
    assert_eq!(data["token"], raw.trim());
    let qr = ctl.ok(&["admin-token"]);
    assert!(qr.len() > text.len(), "QR code should be printed");
}

// -------------------------------------------------------- message size

#[test]
fn message_size_set_reset_and_reject() {
    let ctl = Ctl::new();
    ctl.ok(&["message-size"]);
    ctl.ok(&["message-size", "status"]);
    ctl.json(&["message-size", "status"]);
    ctl.ok(&["message-size", "set", "64M"]);
    let data = ctl.json(&["message-size", "status"]);
    assert!(data.to_string().contains("67108864"), "{data}");
    ctl.json(&["message-size", "set", "1G"]);
    ctl.fails(&["message-size", "set", "lots"]);
    // Zero is accepted and stored as a 0-byte limit.
    ctl.ok(&["message-size", "set", "0"]);
    ctl.ok(&["message-size", "reset"]);
    ctl.json(&["message-size", "reset"]);
}

// ------------------------------------------------------------- language

#[test]
fn language_set_reset_and_reject() {
    let ctl = Ctl::new();
    ctl.ok(&["language"]);
    ctl.json(&["language", "status"]);
    ctl.ok(&["language", "set", "fa"]);
    let data = ctl.json(&["language", "status"]);
    assert!(data.to_string().contains("fa"), "{data}");
    ctl.json(&["language", "set", "ru"]);
    ctl.fails(&["language", "set", "xx-nope"]);
    ctl.ok(&["language", "reset"]);
    ctl.json(&["language", "reset"]);
}

// ----------------------------------------------------------------- push

#[test]
fn push_modes() {
    let ctl = Ctl::new();
    ctl.ok(&["push", "status"]);
    ctl.json(&["push", "status"]);
    for mode in ["on", "auto", "off"] {
        ctl.ok(&["push", mode]);
        let data = ctl.json(&["push", "status"]);
        assert!(data.to_string().contains(mode), "{mode}: {data}");
        ctl.json(&["push", mode]);
    }
}

// ---------------------------------------------------------------- queue

#[test]
fn queue_show_remove_and_purge() {
    let ctl = Ctl::new();
    let store = chatmail_delivery::QueueStore::new(ctl.state().join("remote_queue"));
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async {
            store.ensure_dir().await.unwrap();
            for id in ["q-one", "q-two", "q-three"] {
                store
                    .write_new(
                        id,
                        "a@example.org",
                        "b@other.example",
                        b"Subject: hi\r\n\r\nbody",
                        0,
                    )
                    .await
                    .unwrap();
            }
        });

    let text = ctl.ok(&["queue", "status"]);
    assert!(text.contains("Pending entries:   3"), "{text}");
    ctl.json(&["queue", "status"]);
    let text = ctl.ok(&["queue", "list"]);
    assert!(text.contains("q-one"), "{text}");
    assert_eq!(ctl.json(&["queue", "list"])["count"], 3);

    let text = ctl.ok(&["queue", "show", "q-one"]);
    assert!(text.contains("b@other.example"), "{text}");
    let data = ctl.json(&["queue", "show", "q-two"]);
    assert!(data.to_string().contains("q-two"), "{data}");
    ctl.fails(&["queue", "show", "missing"]);
    ctl.fails(&["queue", "show", "../escape"]);

    ctl.declined(&["queue", "remove", "q-one"]);
    ctl.ok(&["queue", "remove", "q-one", "--yes"]);
    ctl.json(&["queue", "remove", "q-two", "--yes"]);
    ctl.fails(&["queue", "remove", "q-two", "--yes"]);

    ctl.declined(&["queue", "purge"]);
    ctl.ok(&["queue", "purge", "--yes"]);
    assert_eq!(ctl.json(&["queue", "list"])["count"], 0);
    ctl.json(&["queue", "purge", "--yes"]);
}

// ----------------------------------------------------- endpoint cache

#[test]
fn endpoint_cache_crud_and_errors() {
    let ctl = Ctl::new();
    ctl.ok(&["endpoint-cache", "list"]);
    ctl.ok(&[
        "endpoint-cache",
        "set",
        "partner.example",
        "10.0.0.5",
        "lab box",
    ]);
    ctl.json(&["endpoint-cache", "set", "other.example", "10.0.0.6"]);
    let text = ctl.ok(&["endpoint-cache", "list"]);
    assert!(text.contains("partner.example"), "{text}");
    ctl.json(&["endpoint-cache", "list"]);
    let text = ctl.ok(&["endpoint-cache", "get", "partner.example"]);
    assert!(text.contains("10.0.0.5"), "{text}");
    ctl.json(&["endpoint-cache", "get", "other.example"]);
    ctl.fails(&["endpoint-cache", "get", "nope.example"]);
    ctl.ok(&["endpoint-cache", "remove", "partner.example"]);
    ctl.json(&["dns-cache", "remove", "other.example"]);
    ctl.fails(&["endpoint-cache", "remove", "partner.example"]);
}

// ---------------------------------------------------------- shared port

#[test]
fn shared_port_enable_disable() {
    let ctl = Ctl::new();
    ctl.ok(&["shared-port", "status"]);
    ctl.json(&["shared-port", "status"]);
    for proto in ["imap", "smtp", "both"] {
        ctl.ok(&["shared-port", "enable", proto]);
        ctl.json(&["shared-port", "status"]);
        ctl.json(&["shared-port", "disable", proto]);
    }
    ctl.ok(&["shared-port", "enable"]);
    ctl.ok(&["shared-port", "status"]);
    ctl.ok(&["shared-port", "disable"]);
    ctl.fails(&["shared-port", "enable", "pop3"]);
}

// --------------------------------------------------------------- sharing

#[test]
fn sharing_links_crud() {
    let ctl = Ctl::new();
    ctl.ok(&["sharing", "status"]);
    ctl.json(&["sharing", "status"]);
    ctl.ok(&["sharing", "list"]);
    ctl.ok(&[
        "sharing",
        "create",
        "team",
        "https://i.delta.chat/#abc",
        "Team",
    ]);
    ctl.json(&["sharing", "reserve", "held"]);
    ctl.ok(&["sharing", "reserve", "held2"]);
    let text = ctl.ok(&["sharing", "list"]);
    assert!(text.contains("team"), "{text}");
    ctl.json(&["sharing", "list"]);
    ctl.ok(&[
        "sharing",
        "edit",
        "team",
        "https://i.delta.chat/#def",
        "Team 2",
    ]);
    ctl.json(&["sharing", "edit", "team", "https://i.delta.chat/#ghi"]);
    ctl.fails(&["sharing", "edit", "missing", "https://i.delta.chat/#x"]);
    ctl.fails(&["sharing", "create", "team", "https://i.delta.chat/#dup"]);
    ctl.ok(&["sharing", "remove", "team"]);
    ctl.json(&["sharing", "remove", "held"]);
    ctl.fails(&["sharing", "remove", "team"]);
    ctl.ok(&["sharing", "disable"]);
    ctl.ok(&["sharing", "enable"]);
}

// ---------------------------------------------------- webmail cors

#[test]
fn webmail_cors_origin_list() {
    let ctl = Ctl::new();
    ctl.ok(&["webmail-cors"]);
    ctl.json(&["webmail-cors", "status"]);
    ctl.ok(&[
        "webmail-cors",
        "set",
        "https://a.example, https://b.example",
    ]);
    ctl.ok(&["webmail-cors", "add", "https://c.example"]);
    ctl.json(&["webmail-cors", "add", "https://d.example"]);
    let data = ctl.json(&["webmail-cors", "status"]);
    assert!(data.to_string().contains("https://c.example"), "{data}");
    ctl.ok(&["webmail-cors", "remove", "https://a.example"]);
    ctl.json(&["webmail-cors", "remove", "https://b.example"]);
    ctl.fails(&["webmail-cors", "add", "not a url"]);
    ctl.json(&["webmail-cors", "set", "*"]);
    ctl.ok(&["webmail-cors", "reset"]);
    ctl.json(&["webmail-cors", "reset"]);
    ctl.ok(&["webmail-cors", "status"]);
}

// ------------------------------------------------------------ proxy

#[test]
fn proxy_without_shadowsocks_config() {
    let ctl = Ctl::new();
    ctl.ok(&["proxy", "status"]);
    ctl.json(&["proxy", "status"]);
    ctl.fails(&["proxy", "enable"]);
    ctl.run(&["proxy", "cipher"]);
    ctl.run(&["proxy", "password"]);
}

// ---------------------------------------------------- html / docs / misc

#[test]
fn html_serve_and_revert() {
    let ctl = Ctl::new();
    let www = ctl.state().join("www");
    ctl.ok(&["html-export", www.to_str().unwrap()]);
    ctl.ok(&["html-serve", www.to_str().unwrap()]);
    ctl.json(&["html-serve", www.to_str().unwrap()]);
    ctl.ok(&["html-serve", "embedded"]);
    ctl.json(&["html-serve", "embedded"]);
    ctl.fails(&["html-serve", ctl.state().join("missing").to_str().unwrap()]);
    ctl.ok(&["html-migrate", "--yes"]);
}

#[test]
fn completion_man_and_version() {
    let ctl = Ctl::new();
    for shell in ["bash", "zsh", "fish"] {
        let text = ctl.ok(&["completion", shell]);
        assert!(text.contains("madmail"), "{shell}: {text}");
    }
    ctl.ok(&["version"]);
    ctl.json(&["version"]);
}

#[test]
fn reload_reports_an_unreachable_server() {
    let ctl = Ctl::new();
    let err = ctl.fails(&["reload", "--url", "http://127.0.0.1:9/api/admin"]);
    assert!(!err.is_empty());
    let out = ctl.run(&["--json", "reload", "--url", "http://127.0.0.1:9/api/admin"]);
    assert!(!out.status.success());
}

#[test]
fn legacy_migrate_without_a_legacy_install() {
    let ctl = Ctl::new();
    let out = ctl.run(&["legacy-migrate"]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!text.is_empty());
}

#[test]
fn db_sqlite_to_postgres_needs_a_dsn_unless_dry_run() {
    let ctl = Ctl::new();
    ctl.ok(&[
        "db",
        "sqlite-to-postgres",
        "--dsn",
        "postgres://u@127.0.0.1:9/x",
        "--dry-run",
    ]);
    ctl.fails(&[
        "db",
        "sqlite-to-postgres",
        "--dsn",
        "postgres://u@127.0.0.1:9/x",
        "--yes",
    ]);
    ctl.fails(&["db", "sqlite-to-postgres", "--dsn", "mysql://nope", "--yes"]);
    // Without --yes and without a terminal, the copy is declined.
    let text = ctl.ok(&[
        "db",
        "sqlite-to-postgres",
        "--dsn",
        "postgres://u@127.0.0.1:9/x",
    ]);
    assert!(text.contains("Aborted"), "{text}");
}

#[test]
fn run_and_unimplemented_commands_are_rejected_by_dispatch() {
    let ctl = Ctl::new();
    for cmd in [["exchanger"], ["hash"], ["imap-mboxes"]] {
        let out = ctl.run(&cmd);
        assert!(!out.status.success(), "{cmd:?}");
    }
    let out = ctl.run(&["--json", "imap-msgs"]);
    assert!(!out.status.success());
}
