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

//! `madmail install` — Madmail `ctl/install.go` parity for `--simple --ip`.

#[cfg(unix)]
mod chown_walk;
mod config;
#[cfg(unix)]
mod system;
#[cfg(unix)]
mod systemd;

use chatmail_acme::{
    generate_self_signed, is_valid_dns_domain, is_valid_ip_for_acme, obtain_certificate,
    parse_http_listen, resolve_domain_to_public_ip, ObtainOptions,
};
use chatmail_config::install_cli::InstallArgs;
#[cfg(not(windows))]
use chatmail_config::is_local_dev_state_dir;
use chatmail_config::{effective_database_config, AppConfig, Args};
use chatmail_db::{init_db_from_config, set_setting, settings_keys};
use chatmail_types::{wrap_ip_domain, ChatmailError, Result};

use self::config::{local_domains_for_ip, render_maddy_conf, InstallConfig};
#[cfg(unix)]
use self::system::SecureInstall;

/// Without Unix there is no service account to guard against; this type has
/// no values, so `Option<&SecureInstall>` is always `None` there.
#[cfg(not(unix))]
pub enum SecureInstall {}
use super::docs;
use super::language::validate_language_code;
use super::output::CtlOut;

fn print_install_plan(cfg: &InstallConfig, args: &InstallArgs) {
    println!(
        "  Install mode:  {}",
        if cfg.system_install {
            "system"
        } else {
            "local"
        }
    );
    println!("  Plan: create directories and prepare TLS certificates");
    if args.cert_only {
        println!("  Plan: certificate-only; skip config, database, binary, docs and systemd");
    } else {
        println!("  Plan: write config and initialize database");
        if cfg.system_install {
            println!(
                "  Plan: install binary at {} and CLI documentation",
                cfg.binary_path.display()
            );
            println!(
                "  Plan: {} systemd unit",
                if cfg.skip_systemd {
                    "skip"
                } else {
                    "install and daemon-reload"
                }
            );
        }
    }
    if cfg.system_install {
        println!(
            "  Plan: {} service account",
            if cfg.skip_user {
                "skip"
            } else {
                "create/update"
            }
        );
        if !args.cert_only {
            println!(
                "  Plan: {} ownership setup",
                if cfg.skip_user { "skip" } else { "apply" }
            );
        }
    } else {
        println!("  Plan: skip host account, ownership, binary, documentation and systemd changes");
        #[cfg(unix)]
        if !args.local {
            println!("  Custom paths selected local mode; use --system to install a host service at these paths.");
        }
    }
}

/// Repair existing host provisioning without entering the full bootstrap pipeline.
fn repair_installation(global: &Args, args: &InstallArgs) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = (global, args);
        Err(ChatmailError::config("installation repair is Unix-only"))
    }
    #[cfg(unix)]
    {
        let cfg = InstallConfig::from_args(global, args)?;
        system::require_root_for_system_install(&cfg, args.dry_run)?;
        let mode = if args.user_only {
            "user-only"
        } else {
            "systemd-only"
        };
        println!("  Install mode: {mode}");
        println!("  Config: {}", cfg.config_path.display());
        println!("  State: {}", cfg.state_dir.display());
        if args.user_only {
            println!("  Plan: create/update service account and apply existing config/TLS/state permissions");
            println!(
                "  TLS: {} / {}",
                cfg.cert_path.display(),
                cfg.key_path.display()
            );
            if !cfg.cert_path.exists() && !cfg.key_path.exists() {
                println!(
                    "  TLS files not found; pass --cert-path/--key-path for custom TLS locations"
                );
            }
        } else {
            println!("  Plan: replace systemd unit and daemon-reload (no enable/start)");
            println!("  Binary: {}", cfg.binary_path.display());
        }
        // A state directory that is not madmail's own is refused before
        // anything changes (read-only, so a dry run reports it too).
        system::check_state_dir(&cfg)?;
        if !args.dry_run {
            // Check prerequisites before account or unit mutations.
            if !cfg.config_path.is_file() || !cfg.state_dir.is_dir() {
                return Err(ChatmailError::config(
                    "repair requires an existing config file and state directory; use the original install paths",
                ));
            }
            if args.user_only {
                system::create_service_user(&cfg, false, true)?;
                let sec = SecureInstall::open(&cfg, false)?;
                // The config file's owner and mode are set after the state
                // walk, so they are the final ones.
                system::setup_permissions(&cfg, sec.as_ref())?;
                system::setup_config_permissions(&cfg, sec.as_ref())?;
            } else {
                system::validate_service_prerequisites(&cfg)?;
                systemd::install_unit(&cfg)?;
                systemd::daemon_reload()?;
            }
        }
        if global.json {
            CtlOut::from_args(global, "install").emit(serde_json::json!({
                "mode": mode,
                "dry_run": args.dry_run,
                "system_install": true,
                "create_service_user": args.user_only,
                "apply_permissions": args.user_only,
                "install_binary": false,
                "install_systemd": args.systemd_only,
                "service_installed": args.systemd_only && !args.dry_run,
                "service_started": false,
            }))?;
        } else if args.dry_run {
            println!(
                "[dry-run] no changes; live execution checks existing installation prerequisites"
            );
        } else {
            println!("Installation repair completed ({mode}).");
        }
        Ok(())
    }
}

pub async fn install(global: &Args, args: &InstallArgs) -> Result<()> {
    if args.user_only || args.systemd_only {
        return repair_installation(global, args);
    }
    if !args.non_interactive && !args.simple {
        return Err(ChatmailError::config(
            "interactive install is not implemented yet; use --non-interactive or --simple",
        ));
    }

    let mut cfg = InstallConfig::from_args(global, args)?;
    resolve_tls_mode(&mut cfg, args)?;

    println!(
        "Installing {} (TLS mode: {})",
        cfg.binary_name, cfg.tls_mode
    );
    println!("  Primary domain: {}", cfg.primary_domain);
    println!("  Hostname:       {}", cfg.hostname);
    println!("  Public IP:      {}", cfg.public_ip);
    println!("  State dir:      {}", cfg.state_dir.display());
    println!("  Config:         {}", cfg.config_path.display());
    println!("  Language:       {}", cfg.language);

    #[cfg(unix)]
    system::require_root_for_system_install(&cfg, args.dry_run)?;
    #[cfg(not(unix))]
    if cfg.system_install {
        return Err(ChatmailError::config(
            "system install is only supported on Unix",
        ));
    }

    print_install_plan(&cfg, args);
    // A state directory that is not madmail's own is refused before anything
    // changes, the service account included (read-only, so a dry run reports
    // it too).
    #[cfg(unix)]
    system::check_state_dir(&cfg)?;
    if args.dry_run {
        if global.json {
            CtlOut::from_args(global, "install").emit(serde_json::json!({
                "dry_run": true,
                "system_install": cfg.system_install,
                "create_service_user": cfg.system_install && !cfg.skip_user,
                "install_binary": cfg.system_install && !args.cert_only,
                "install_systemd": cfg.system_install && !cfg.skip_systemd && !args.cert_only,
            }))?;
        } else {
            println!("[dry-run] would run full install steps");
        }
        return Ok(());
    }

    #[cfg(unix)]
    {
        if cfg.system_install && !args.skip_systemd && !args.cert_only {
            systemd::check_unit_path(&cfg)?;
        }
        if !args.cert_only {
            system::check_binary_path(&cfg, None)?;
        }
        system::create_service_user(&cfg, false, false)?;
    }
    // From here on, root changes files for a system install only through this
    // handle (checked resolution, descriptors, no links followed), also with
    // `--skip-user` when the service account exists.
    #[cfg(unix)]
    let sec = SecureInstall::open(&cfg, true)?;
    #[cfg(unix)]
    if !args.cert_only {
        system::check_binary_path(&cfg, sec.as_ref())?;
    }
    #[cfg(not(unix))]
    let sec: Option<SecureInstall> = None;
    let sec = sec.as_ref();
    create_directories(&cfg, sec)?;
    generate_dkim_keys(&cfg, sec);
    if let Err(e) = setup_certificates(&cfg, args, sec).await {
        return Err(cert_step_failed(e));
    }
    if args.cert_only {
        if global.json {
            CtlOut::from_args(global, "install").emit(serde_json::json!({
                "cert_only": true,
                "primary_domain": cfg.primary_domain,
                "tls_mode": cfg.tls_mode,
                "cert_path": cfg.cert_path.display().to_string(),
                "key_path": cfg.key_path.display().to_string(),
            }))?;
        } else {
            println!("\nCertificate setup completed (--cert-only).");
            println!("  Cert: {}", cfg.cert_path.display());
            println!("  Key:  {}", cfg.key_path.display());
            println!("\nNext: run full install with --tls-mode file --no-obtain-certificate,");
            println!("  or re-run install without --cert-only to finish setup.");
        }
        return Ok(());
    }
    ensure_secrets(&mut cfg)?;
    write_config(&cfg, sec)?;
    #[cfg(unix)]
    {
        // The config file's owner and mode are set after the state walk, so
        // they are the final ones.
        system::setup_permissions(&cfg, sec)?;
        system::setup_config_permissions(&cfg, sec)?;
    }
    // After the walk: with a service account the database is opened as that
    // account (see `seed_install_language`).
    seed_install_language(&cfg, sec).await?;
    #[cfg(unix)]
    {
        system::install_binary(&cfg, sec, false)?;
        if cfg.system_install {
            docs::install_cli_docs(&cfg.binary_name, false)?;
        }
    }
    #[cfg(unix)]
    if cfg.system_install && !args.skip_systemd {
        systemd::install_unit(&cfg)?;
        systemd::daemon_reload()?;
    }

    let post = run_post_install_windows_steps(global, args, &cfg).await?;

    if global.json {
        let doc_paths = docs::CliDocPaths::for_binary(&cfg.binary_name);
        CtlOut::from_args(global, "install").emit(serde_json::json!({
            "installed": true,
            "primary_domain": cfg.primary_domain,
            "paths_explicit": cfg.paths_explicit,
            "config": cfg.config_path.display().to_string(),
            "state_dir": cfg.state_dir.display().to_string(),
            "system_install": cfg.system_install,
            "service_installed": post.service_installed || (cfg.system_install && !cfg.skip_systemd),
            "service_started": post.service_started,
            "firewall_applied": post.firewall_applied,
            "man_page": if cfg.system_install { Some(doc_paths.man_page.display().to_string()) } else { None },
            "completions": if cfg.system_install {
                Some({
                    let p = &doc_paths;
                    serde_json::json!({
                        "bash": p.bash_completion.display().to_string(),
                        "zsh": p.zsh_completion.display().to_string(),
                        "fish": p.fish_completion.display().to_string(),
                    })
                })
            } else {
                None
            },
        }))?;
    } else {
        print_next_steps(&cfg);
        println!("\nInstallation completed successfully.");
    }
    Ok(())
}

#[derive(Default)]
struct PostInstallWindows {
    service_installed: bool,
    service_started: bool,
    firewall_applied: bool,
}

/// `--install-service` / `--start-service` / `--firewall` (Windows only; notice on Unix).
async fn run_post_install_windows_steps(
    global: &Args,
    args: &InstallArgs,
    cfg: &InstallConfig,
) -> Result<PostInstallWindows> {
    let want_service = args.install_service || args.start_service;
    let want_firewall = args.firewall;
    if !want_service && !want_firewall {
        return Ok(PostInstallWindows::default());
    }

    #[cfg(not(windows))]
    {
        let _ = (global, cfg);
        if want_service {
            eprintln!(
                "note: --install-service / --start-service apply on Windows only (use systemd unit on Linux)"
            );
        }
        if want_firewall {
            eprintln!(
                "note: --firewall applies on Windows only (configure firewalld/ufw on Linux)"
            );
        }
        Ok(PostInstallWindows::default())
    }

    #[cfg(windows)]
    {
        use chatmail_config::{ServiceCommand, DEFAULT_WINDOWS_SERVICE_NAME};

        use super::firewall_cmd;
        use super::service_cmd;

        let mut post = PostInstallWindows::default();
        // Service registration must use the written config/state paths.
        let mut service_args = global.clone();
        service_args.config = cfg.config_path.clone();
        service_args.state_dir = cfg.state_dir.clone();

        if want_service {
            let start = args.start_service;
            service_cmd::service(
                &service_args,
                &ServiceCommand::Install {
                    name: DEFAULT_WINDOWS_SERVICE_NAME.into(),
                    start,
                },
            )
            .await?;
            post.service_installed = true;
            post.service_started = start;
        }
        if want_firewall {
            firewall_cmd::apply_rules(
                cfg.enable_turn,
                cfg.enable_ss,
                cfg.enable_iroh,
                // Install writes no relay range override, so the server uses the default.
                chatmail_config::turn_relay_ports::TurnRelayPortRange::default_range(),
            )?;
            post.firewall_applied = true;
            if !global.json {
                println!("✓ Windows Firewall rules applied");
            }
        }
        Ok(post)
    }
}

fn resolve_tls_mode(cfg: &mut InstallConfig, args: &InstallArgs) -> Result<()> {
    if args.auto_ip_cert {
        if !is_valid_ip_for_acme(&cfg.public_ip) {
            eprintln!(
                "warning: --auto-ip-cert ignored: {} is not a public IP",
                cfg.public_ip
            );
        } else {
            cfg.tls_mode = "autocert".into();
            cfg.generate_certs = false;
            cfg.turn_off_tls = args.turn_off_tls;
            if cfg.acme_email.is_empty() {
                return Err(ChatmailError::config(
                    "--acme-email is required with --auto-ip-cert (must be user@domain, not user@IP)",
                ));
            }
            return Ok(());
        }
    }

    if !cfg.tls_mode.is_empty() {
        match cfg.tls_mode.as_str() {
            "autocert" => {
                cfg.generate_certs = false;
                if cfg.acme_email.is_empty() {
                    let bare = cfg.primary_domain.trim_matches(|c| c == '[' || c == ']');
                    cfg.acme_email = format!("admin@{bare}");
                }
            }
            "file" => cfg.generate_certs = false,
            "self_signed" => cfg.generate_certs = true,
            other => {
                eprintln!("warning: unknown tls-mode {other:?}, treating as file");
                cfg.tls_mode = "file".into();
                cfg.generate_certs = false;
            }
        }
        return Ok(());
    }

    if cfg.cert_path.is_file() && cfg.key_path.is_file() {
        cfg.tls_mode = "file".into();
        cfg.generate_certs = false;
        return Ok(());
    }

    if is_valid_dns_domain(&cfg.primary_domain) {
        cfg.tls_mode = "autocert".into();
        cfg.generate_certs = false;
        let bare = cfg.primary_domain.trim_matches(|c| c == '[' || c == ']');
        if cfg.acme_email.is_empty() {
            cfg.acme_email = format!("admin@{bare}");
        }
        return Ok(());
    }

    cfg.tls_mode = "self_signed".into();
    cfg.generate_certs = true;
    Ok(())
}

fn effective_obtain_certificate(args: &InstallArgs) -> bool {
    if args.no_obtain_certificate {
        return false;
    }
    if args.obtain_certificate {
        return true;
    }
    true
}

/// Annotate certificate-step failures so operators know install aborted early
/// (config / Windows service / systemd were not applied).
fn cert_step_failed(err: ChatmailError) -> ChatmailError {
    let mut msg = err.to_string();
    // Avoid "configuration error: configuration error: …" when re-wrapping.
    const PREFIX: &str = "configuration error: ";
    while let Some(rest) = msg.strip_prefix(PREFIX) {
        msg = rest.to_string();
    }
    if msg.contains("Install incomplete") || msg.contains("Install stopped") {
        return ChatmailError::config(msg);
    }
    #[cfg(windows)]
    let note = "\n\n*** Install incomplete ***\n\
         TLS / Let's Encrypt failed above, so install stopped before writing final config \
         and before registering the Windows service (Madmail) or applying full firewall rules.\n\
         That is why the service may be missing after the setup wizard.\n\
         Tip: install opens TCP 80 for HTTP-01 when possible; also open any cloud/provider \
         firewall for inbound 80. Or use self-signed in the wizard / `--tls-mode self_signed --no-obtain-certificate`.";
    #[cfg(not(windows))]
    let note = "\n\n*** Install incomplete ***\n\
         TLS / Let's Encrypt failed above, so install stopped before writing final config \
         and before installing the systemd unit (later steps were not run).\n\
         Fix HTTP-01 / DNS reachability and re-run install, or use \
         `--tls-mode self_signed --no-obtain-certificate` for a lab finish.";
    ChatmailError::config(format!("{msg}{note}"))
}

async fn setup_certificates(
    cfg: &InstallConfig,
    args: &InstallArgs,
    sec: Option<&SecureInstall>,
) -> Result<()> {
    if cfg.generate_certs {
        println!("Generating self-signed certificate…");
        #[cfg(unix)]
        if let Some(sec) = sec {
            let (cert, key) = chatmail_acme::self_signed_pems(&cfg.primary_domain, &cfg.hostname)?;
            let owner = sec.tls_owner();
            sec.write_file(&cfg.cert_path, cert.as_bytes(), 0o640, owner)?;
            sec.write_file(&cfg.key_path, key.as_bytes(), 0o600, owner)?;
            return Ok(());
        }
        generate_self_signed(
            &cfg.primary_domain,
            &cfg.hostname,
            &cfg.public_ip,
            &cfg.cert_path,
            &cfg.key_path,
        )?;
        return Ok(());
    }

    let obtain = effective_obtain_certificate(args);
    let missing_pems = !cfg.cert_path.is_file() || !cfg.key_path.is_file();
    let should_obtain =
        obtain && (cfg.tls_mode == "autocert" || (cfg.tls_mode == "file" && missing_pems));

    if should_obtain {
        if cfg.acme_email.is_empty() {
            return Err(ChatmailError::config(
                "--acme-email is required to obtain a Let's Encrypt certificate during install",
            ));
        }
        // Windows: open TCP 80 before HTTP-01. Full --firewall runs only after install;
        // without this, Defender Firewall blocks Let's Encrypt while netstat shows :80 free.
        #[cfg(windows)]
        {
            match super::firewall_cmd::ensure_http01_inbound() {
                Ok(()) => {
                    println!(
                        "✓ Windows Firewall: inbound TCP 80 allowed for Let's Encrypt HTTP-01"
                    );
                }
                Err(e) => {
                    eprintln!(
                        "warning: could not open Windows Firewall for TCP 80 ({e}). \
                         If Let's Encrypt fails, allow inbound TCP 80 manually and retry."
                    );
                }
            }
        }
        let label = if is_valid_ip_for_acme(&cfg.primary_domain) {
            "short-lived IP"
        } else {
            "DNS"
        };
        let http_listen = parse_http_listen(&args.http_listen)?;
        println!("Obtaining Let's Encrypt {label} certificate (HTTP-01 on {http_listen})…");
        let opts = ObtainOptions {
            domain: cfg.primary_domain.clone(),
            email: cfg.acme_email.clone(),
            state_dir: cfg.state_dir.clone(),
            cert_path: Some(cfg.cert_path.clone()),
            key_path: Some(cfg.key_path.clone()),
            http_listen,
            staging: false,
            skip_if_valid: false,
        };
        #[cfg(unix)]
        if let Some(sec) = sec {
            return obtain_into_staging(cfg, opts, sec).await;
        }
        let _ = sec;
        obtain_certificate(&opts).await?;
    } else if cfg.tls_mode == "file" {
        if missing_pems {
            return Err(ChatmailError::config(format!(
                "tls-mode file requires existing cert and key:\n  {}\n  {}\n\
                 Obtain first: madmail install --cert-only … --acme-email …\n\
                 or: madmail install --tls-mode file --acme-email … (omit --no-obtain-certificate)",
                cfg.cert_path.display(),
                cfg.key_path.display()
            )));
        }
        println!("Using existing certificate files");
    }
    Ok(())
}

/// Obtain a certificate with the ACME client writing only into a private,
/// root-owned staging directory, then store the results with
/// [`SecureInstall::write_file`]: the client itself writes by path and follows
/// links, so it never writes into the state tree or the TLS paths directly.
/// The Let's Encrypt account (`autocert/le-account.json`) is copied in and out.
#[cfg(unix)]
async fn obtain_into_staging(
    cfg: &InstallConfig,
    mut opts: ObtainOptions,
    sec: &SecureInstall,
) -> Result<()> {
    let staging = system::StagingDir::create(sec)?;
    let account = cfg.state_dir.join("autocert/le-account.json");
    let staged_account = staging.path().join("autocert/le-account.json");
    let io = |op: &str, path: &std::path::Path, e: std::io::Error| {
        ChatmailError::config(format!("{op} {}: {e}", path.display()))
    };
    if let Some(bytes) = sec.read_file(&account, 1 << 20)? {
        std::fs::create_dir_all(staging.path().join("autocert"))
            .map_err(|e| io("mkdir", staging.path(), e))?;
        std::fs::write(&staged_account, bytes).map_err(|e| io("write", &staged_account, e))?;
    }
    let cert = staging.path().join("certs/fullchain.pem");
    let key = staging.path().join("certs/privkey.pem");
    opts.state_dir = staging.path().to_path_buf();
    opts.cert_path = Some(cert.clone());
    opts.key_path = Some(key.clone());
    obtain_certificate(&opts).await?;
    let read = |path: &std::path::Path| std::fs::read(path).map_err(|e| io("read", path, e));
    let owner = sec.tls_owner();
    sec.write_file(&cfg.cert_path, &read(&cert)?, 0o640, owner)?;
    sec.write_file(&cfg.key_path, &read(&key)?, 0o600, owner)?;
    if staged_account.is_file() {
        sec.write_file(&account, &read(&staged_account)?, 0o600, None)?;
    }
    Ok(())
}

/// With a service account the key files are created through
/// [`SecureInstall`]: the private key with create-new (mode 0600; an existing
/// one is read only when it is a regular file with one link that belongs to
/// the service account), the `TXT` file by create-new-then-rename. Both get
/// the service account as owner on creation (with `--skip-user`, see
/// [`SecureInstall::write_file`]), so a run that stops at a later step leaves
/// keys the service can read. Otherwise [`DkimSigner::load_or_create`] is
/// used.
///
/// [`DkimSigner::load_or_create`]: chatmail_delivery::dkim::DkimSigner::load_or_create
fn generate_dkim_keys(cfg: &InstallConfig, sec: Option<&SecureInstall>) {
    use chatmail_delivery::dkim::{public_txt_path, DKIM_SELECTOR};
    #[cfg(unix)]
    if let Some(sec) = sec {
        let txt = public_txt_path(&cfg.state_dir, DKIM_SELECTOR);
        match secure_dkim_keys(cfg, sec) {
            Ok(()) => println!(
                "  DKIM:           selector '{DKIM_SELECTOR}' — publish TXT default._domainkey ({})\n                   madmail dkim show",
                txt.display()
            ),
            Err(e) => println!("  DKIM:           skipped ({e})"),
        }
        return;
    }
    let _ = sec;
    match chatmail_delivery::dkim::DkimSigner::load_or_create(
        &cfg.state_dir,
        DKIM_SELECTOR,
        &cfg.primary_domain,
    ) {
        Ok(_) => {
            let txt = public_txt_path(&cfg.state_dir, DKIM_SELECTOR);
            println!(
                "  DKIM:           selector '{DKIM_SELECTOR}' — publish TXT default._domainkey ({})\n                   madmail dkim show",
                txt.display()
            );
        }
        Err(e) => {
            println!("  DKIM:           skipped ({e})");
        }
    }
}

#[cfg(unix)]
fn secure_dkim_keys(cfg: &InstallConfig, sec: &SecureInstall) -> Result<()> {
    use chatmail_delivery::dkim::{
        generate_private_key_pem, private_key_path, public_txt_from_private_pem, public_txt_path,
        signing_domain, DKIM_SELECTOR,
    };
    let primary = &cfg.primary_domain;
    if primary
        .split(|c: char| c.is_whitespace() || c == ',')
        .find_map(signing_domain)
        .is_none()
    {
        return Err(ChatmailError::config(format!(
            "DKIM d= cannot be an IP literal ({primary}); publish a DNS name"
        )));
    }
    let private = private_key_path(&cfg.state_dir, DKIM_SELECTOR);
    let pem = match sec.read_file(&private, 1 << 20)? {
        Some(bytes) => String::from_utf8(bytes)
            .map_err(|_| ChatmailError::config(format!("{} is not UTF-8", private.display())))?,
        None => {
            let pem = generate_private_key_pem().map_err(ChatmailError::config)?;
            if !sec.create_new_file(&private, pem.as_bytes(), 0o600)? {
                return Err(ChatmailError::config(format!(
                    "{} appeared while install was creating it",
                    private.display()
                )));
            }
            pem
        }
    };
    let txt = public_txt_from_private_pem(&pem).map_err(ChatmailError::config)?;
    sec.write_file(
        &public_txt_path(&cfg.state_dir, DKIM_SELECTOR),
        format!("{txt}\n").as_bytes(),
        0o644,
        None,
    )
}

fn create_directories(cfg: &InstallConfig, sec: Option<&SecureInstall>) -> Result<()> {
    let config_dir = cfg
        .config_path
        .parent()
        .unwrap_or(std::path::Path::new("/etc/madmail"));
    for dir in [
        &cfg.state_dir,
        cfg.state_dir.join("messages").as_path(),
        cfg.state_dir.join("remote_queue").as_path(),
        cfg.state_dir.join("autocert").as_path(),
        cfg.state_dir.join("dkim").as_path(),
        config_dir,
        cfg.cert_path.parent().unwrap_or(config_dir),
    ] {
        #[cfg(unix)]
        if let Some(sec) = sec {
            sec.ensure_dir(dir)?;
            continue;
        }
        let _ = sec;
        // A system install without a service account (`--skip-user` before
        // the account exists) marks a state directory it creates as madmail's,
        // as [`SecureInstall::open`] does, so a later run with the account
        // accepts it while it is still root's.
        let mark = cfg.system_install && dir == cfg.state_dir.as_path() && !dir.exists();
        std::fs::create_dir_all(dir)
            .map_err(|e| ChatmailError::config(format!("mkdir {}: {e}", dir.display())))?;
        #[cfg(unix)]
        if mark {
            use std::os::unix::fs::OpenOptionsExt;
            let marker = dir.join(system::STATE_MARKER);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o644)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&marker)
                .map_err(|e| ChatmailError::config(format!("create {}: {e}", marker.display())))?;
        }
        #[cfg(not(unix))]
        let _ = mark;
    }
    Ok(())
}

/// SQLite opens files by path and follows links, so when the state directory
/// is controlled by the service account (after the ownership walk, or on a
/// `--skip-user` reinstall into a tree the service already owns) the database
/// is opened with the service account's effective uid, gid and groups
/// ([`secure_fs::AsService`](super::secure_fs::AsService)): whatever a link
/// planted in the state tree points at, the open can only reach what the
/// service account could reach itself, and new database files belong to it.
/// Only the effective ids change; the saved uid stays 0 (see
/// `docs/TDD/12-security.md`). A root-owned state directory (`--skip-user`
/// into a new directory) is used as root.
async fn seed_install_language(cfg: &InstallConfig, sec: Option<&SecureInstall>) -> Result<()> {
    let app_config = AppConfig {
        state_dir: Some(cfg.state_dir.clone()),
        language: Some(cfg.language.clone()),
        ..Default::default()
    };

    let database = effective_database_config(&cfg.state_dir, &app_config);
    #[cfg(unix)]
    let identity = match sec.filter(|s| s.state_dir_is_service_controlled()) {
        Some(sec) => Some(
            super::secure_fs::AsService::enter(sec.uid, sec.gid).map_err(|e| {
                ChatmailError::config(format!("switch to the service account: {e}"))
            })?,
        ),
        None => None,
    };
    #[cfg(not(unix))]
    let _ = sec;
    let seeded = async {
        let pool = init_db_from_config(&database).await?;
        let result = set_setting(&pool, settings_keys::LANGUAGE, &cfg.language).await;
        // Close every connection before the identity changes back.
        match pool.connection() {
            chatmail_db::pool::DbConnection::Sqlite(p) => p.close().await,
            chatmail_db::pool::DbConnection::Postgres(p) => p.close().await,
        }
        result
    }
    .await;
    #[cfg(unix)]
    if let Some(identity) = identity {
        identity
            .leave()
            .map_err(|e| ChatmailError::config(format!("switch back to root: {e}")))?;
    }
    seeded?;
    println!("✓ Seeded website language in database: {}", cfg.language);
    Ok(())
}

/// The config file holds `ss_password` and `turn_secret`, so it is created
/// with mode 0640 from the start. With a service account it is written with
/// [`SecureInstall::write_config_file`]: outside the state tree owned by
/// `root:gid` (with `--skip-user` the previous file's owner, or root); inside
/// it owned by the service account (with `--skip-user` only when the previous
/// file was the service account's, else root). Otherwise it is opened with
/// `O_NOFOLLOW` and keeps the caller as owner.
fn write_config(cfg: &InstallConfig, sec: Option<&SecureInstall>) -> Result<()> {
    let text = render_maddy_conf(cfg);
    #[cfg(unix)]
    if let Some(sec) = sec {
        let owner = if cfg.skip_user {
            sec.existing_owner(&cfg.config_path)
        } else {
            Some((0, sec.gid))
        };
        sec.write_config_file(&cfg.config_path, text.as_bytes(), owner)?;
        println!("✓ Wrote {}", cfg.config_path.display());
        return Ok(());
    }
    let _ = sec;
    if let Some(parent) = cfg.config_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ChatmailError::config(format!("mkdir {}: {e}", parent.display())))?;
    }
    let write_err = |e: std::io::Error| {
        ChatmailError::config(format!("write {}: {e}", cfg.config_path.display()))
    };
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o640)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&cfg.config_path)
            .map_err(write_err)?;
        // An existing file keeps its mode on open; set it on the descriptor.
        file.set_permissions(std::fs::Permissions::from_mode(0o640))
            .map_err(|e| ChatmailError::config(format!("chmod config: {e}")))?;
        file.write_all(text.as_bytes()).map_err(write_err)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&cfg.config_path, text).map_err(write_err)?;
    println!("✓ Wrote {}", cfg.config_path.display());
    Ok(())
}

fn ensure_secrets(cfg: &mut InstallConfig) -> Result<()> {
    ensure_ss_password(cfg)?;
    if cfg.enable_turn && cfg.turn_secret.is_empty() {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|e| ChatmailError::config(format!("turn secret: {e}")))?;
        cfg.turn_secret =
            base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, b);
    }
    Ok(())
}

fn print_next_steps(cfg: &InstallConfig) {
    println!("\nNext steps:");
    if cfg.tls_mode == "autocert" {
        println!(
            "  • TLS renewal: in-process task renew-certificate (daily while server runs; IP <4d, DNS <30d)"
        );
    }
    if cfg.system_install && !cfg.skip_systemd {
        println!(
            "  • Start:  systemctl reset-failed {} ; systemctl enable --now {}",
            cfg.binary_name, cfg.binary_name
        );
        println!(
            "  • Logs:   journalctl -u {} -n 100 --no-pager",
            cfg.binary_name
        );
    } else if !cfg.system_install {
        println!(
            "  • Start:  {} --config {} run --libexec {}",
            cfg.binary_name,
            cfg.config_path.display(),
            cfg.state_dir.display()
        );
        #[cfg(windows)]
        {
            println!(
                "  • Windows service:  madmail --config {} --state-dir {} service install --start",
                cfg.config_path.display(),
                cfg.state_dir.display()
            );
            println!("  • Prefer the Madmail setup wizard for non-technical installs.");
        }
    }
    println!("  • Admin:  madmail admin-token");
    if cfg.system_install {
        println!(
            "  • Docs:   man {0}  (tab completion: bash/zsh/fish)",
            cfg.binary_name
        );
    }
    if is_valid_dns_domain(&cfg.primary_domain) {
        println!(
            "  • DNS:    ensure A/AAAA + MX for {}; optional SPF/DKIM/DMARC — see docs/project/user-guide/12-dns-mail-auth.md",
            cfg.primary_domain
        );
        println!(
            "  • Federation check: curl -sI https://{}/mxdeliv",
            cfg.hostname
        );
    }
    if cfg.tls_mode == "self_signed" || cfg.turn_off_tls {
        println!("  • Delta Chat: use turn_off_tls / accept self-signed certs for IP relays");
    }
}

impl InstallConfig {
    fn from_args(global: &Args, args: &InstallArgs) -> Result<Self> {
        let binary_name = std::env::args()
            .next()
            .and_then(|p| {
                std::path::Path::new(&p)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "madmail".into());
        // Windows argv0 is often `madmail.exe` — strip for service name / conf basename.
        let binary_name = binary_name
            .strip_suffix(".exe")
            .unwrap_or(&binary_name)
            .to_string();

        let config_dir = args
            .config_dir
            .clone()
            .unwrap_or_else(default_install_config_dir);
        let state_dir = resolve_install_state_dir(&binary_name, global, args, &config_dir);
        let default_config_dir = default_install_config_dir();
        let default_state_dir = default_install_state_dir(&binary_name);
        // Global `--state-dir` default leaks into install args via clap; treat default paths as implicit.
        let config_explicit = args
            .config_dir
            .as_ref()
            .is_some_and(|d| d != &default_config_dir);
        let state_explicit = args
            .state_dir
            .as_ref()
            .is_some_and(|d| d != &default_state_dir);
        let use_default_systemd_paths = !config_explicit
            && !state_explicit
            && config_dir == default_config_dir
            && state_dir == default_state_dir;
        let paths_explicit = !use_default_systemd_paths;
        let config_path = config_dir.join(format!("{binary_name}.conf"));
        let cert_dir = config_dir.join("certs");
        let cert_path = args
            .cert_path
            .clone()
            .unwrap_or_else(|| cert_dir.join("fullchain.pem"));
        let key_path = args
            .key_path
            .clone()
            .unwrap_or_else(|| cert_dir.join("privkey.pem"));

        // System install (service user + systemd unit) is Unix-only. On Windows,
        // install always writes local ProgramData-style paths without systemd.
        #[cfg(windows)]
        let system_install = false;
        #[cfg(not(windows))]
        let system_install = !args.local
            && (args.system
                || args.user_only
                || args.systemd_only
                || config_dir.starts_with("/etc/")
                || state_dir.starts_with("/var/lib/")
                || (args.simple && !paths_explicit));
        if args.system && args.local {
            return Err(ChatmailError::config(
                "--system and --local cannot be combined",
            ));
        }
        #[cfg(windows)]
        if args.system || args.user_only || args.systemd_only {
            return Err(ChatmailError::config(
                "--system is Unix-only; use --install-service on Windows",
            ));
        }

        let binary_path = args.binary_path.clone().unwrap_or_else(|| {
            #[cfg(windows)]
            {
                PathBuf::from(format!("{binary_name}.exe"))
            }
            #[cfg(not(windows))]
            {
                PathBuf::from(format!("/usr/local/bin/{binary_name}"))
            }
        });

        if system_install {
            for (flag, path) in [
                ("--config-dir", &config_dir),
                ("--state-dir", &state_dir),
                ("--binary-path", &binary_path),
            ] {
                if path.to_string_lossy().chars().any(char::is_control) {
                    return Err(ChatmailError::config(format!(
                        "{flag} must not contain control characters"
                    )));
                }
                if !path.is_absolute() {
                    return Err(ChatmailError::config(format!(
                        "{flag} must be absolute for a system install"
                    )));
                }
                // systemd strips trailing whitespace and treats a trailing `\`
                // as a line continuation, so such paths cannot be written to the unit.
                if path
                    .to_string_lossy()
                    .ends_with(|c: char| c.is_whitespace() || c == '\\')
                {
                    return Err(ChatmailError::config(format!(
                        "{flag} must not end with whitespace or a backslash for a system install"
                    )));
                }
            }
        }

        let (primary_domain, hostname, public_ip, local_domains, turn_off_tls) = if args.user_only
            || args.systemd_only
        {
            // Repair does not read domain/TLS settings or perform DNS lookups.
            (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                false,
            )
        } else if args.simple {
            if let Some(domain) = args.domain.clone() {
                let bare = domain
                    .trim()
                    .trim_matches(|c| c == '[' || c == ']')
                    .to_string();
                if bare.parse::<std::net::IpAddr>().is_ok() {
                    return Err(ChatmailError::config(format!(
                        "--simple --domain requires a DNS hostname, not an IP address; use --simple --ip for IP installs (got {domain:?})"
                    )));
                }
                if !is_valid_dns_domain(&bare) {
                    return Err(ChatmailError::config(format!(
                        "invalid domain for --simple --domain: {bare:?}"
                    )));
                }
                let hostname = args.hostname.clone().unwrap_or_else(|| bare.clone());
                let public_ip = match args.ip.clone() {
                    Some(ip) => ip,
                    None => resolve_domain_to_public_ip(&bare)?,
                };
                (
                    bare,
                    hostname,
                    public_ip,
                    "$(primary_domain)".into(),
                    args.turn_off_tls,
                )
            } else {
                let ip = args.ip.clone().ok_or_else(|| {
                    ChatmailError::config(
                        "--ip or --domain is required for --simple install (see README: --simple --ip or --simple --domain)",
                    )
                })?;
                let bare = ip.trim().trim_matches(|c| c == '[' || c == ']').to_string();
                if bare.parse::<std::net::IpAddr>().is_err() {
                    return Err(ChatmailError::config(format!(
                        "--simple --ip requires an IPv4/IPv6 address, got {ip:?}"
                    )));
                }

                let wrapped = wrap_ip_domain(&bare);
                let hostname = bare.clone();
                let local_domains = local_domains_for_ip(&bare);

                (
                    wrapped,
                    hostname,
                    bare,
                    local_domains,
                    args.turn_off_tls || !args.auto_ip_cert,
                )
            }
        } else {
            let domain = args.domain.clone().ok_or_else(|| {
                ChatmailError::config("--domain is required (or use --simple --ip)")
            })?;
            let bare = domain
                .trim()
                .trim_matches(|c| c == '[' || c == ']')
                .to_string();
            let hostname = args.hostname.clone().unwrap_or_else(|| bare.clone());
            let public_ip = match args.ip.clone() {
                Some(ip) => ip,
                None => resolve_domain_to_public_ip(&bare)?,
            };
            (
                bare,
                hostname,
                public_ip,
                "$(primary_domain)".into(),
                args.turn_off_tls,
            )
        };

        let enable_ss = args.enable_ss || args.simple;
        // TURN defaults on (Delta Chat calls); `--no-turn` opts out (installer checkbox).
        let enable_turn = !args.no_turn;
        let language = validate_language_code(&args.lang)?;
        let enable_chatmail = args.enable_chatmail || args.simple || args.domain.is_some();

        Ok(Self {
            binary_name: binary_name.clone(),
            binary_path,
            maddy_user: binary_name.clone(),
            maddy_group: binary_name.clone(),
            hostname,
            primary_domain,
            local_domains,
            runtime_dir: {
                #[cfg(windows)]
                {
                    state_dir.join("run").to_string_lossy().into_owned()
                }
                #[cfg(not(windows))]
                {
                    format!("/run/{binary_name}")
                }
            },
            state_dir,
            public_ip,
            tls_mode: args.tls_mode.clone().unwrap_or_default(),
            cert_path,
            key_path,
            acme_email: args.acme_email.clone().unwrap_or_default(),
            generate_certs: false,
            turn_off_tls,
            enable_chatmail,
            enable_contact_sharing: true,
            enable_ss,
            enable_turn,
            enable_iroh: args.enable_iroh,
            turn_port: "3478".into(),
            turn_secret: String::new(),
            turn_ttl: 86400,
            ss_addr: "0.0.0.0:8388".into(),
            ss_password: String::new(),
            ss_cipher: "aes-128-gcm".into(),
            language,
            config_dir,
            config_path,
            paths_explicit,
            use_default_systemd_paths,
            system_install,
            skip_user: args.skip_user,
            skip_systemd: args.skip_systemd,
            generated: chrono_like_now(),
        })
    }
}

fn ensure_ss_password(cfg: &mut InstallConfig) -> Result<()> {
    if !cfg.enable_ss || !cfg.ss_password.is_empty() {
        return Ok(());
    }
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| ChatmailError::config(format!("ss password: {e}")))?;
    cfg.ss_password = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, b);
    Ok(())
}

/// Production install config dir: FHS on Unix, `%ProgramData%\Madmail\config` on Windows.
fn default_install_config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        windows_madmail_root().join("config")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/etc/madmail")
    }
}

/// Production install state dir: `/var/lib/<binary>` on Unix, `%ProgramData%\Madmail\data` on Windows.
fn default_install_state_dir(binary_name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = binary_name;
        windows_madmail_root().join("data")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(format!("/var/lib/{binary_name}"))
    }
}

#[cfg(windows)]
fn windows_madmail_root() -> PathBuf {
    std::env::var_os("PROGRAMDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("Madmail")
}

fn resolve_install_state_dir(
    binary_name: &str,
    global: &Args,
    args: &InstallArgs,
    config_dir: &std::path::Path,
) -> PathBuf {
    if let Some(dir) = &args.state_dir {
        return dir.clone();
    }
    #[cfg(windows)]
    {
        let _ = (global, config_dir);
        return default_install_state_dir(binary_name);
    }
    #[cfg(not(windows))]
    {
        if args.simple || config_dir.starts_with("/etc/") {
            return PathBuf::from(format!("/var/lib/{binary_name}"));
        }
        if global.state_dir.is_relative() || is_local_dev_state_dir(&global.state_dir) {
            return PathBuf::from(format!("/var/lib/{binary_name}"));
        }
        global.state_dir.clone()
    }
}

fn chrono_like_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

use std::path::PathBuf;

#[cfg(test)]
mod tests {
    use super::*;
    use chatmail_config::Args;

    #[test]
    fn install_mode_flags_conflict() {
        use clap::Parser;
        assert!(InstallArgs::try_parse_from(["install", "--system", "--local"]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn explicit_modes_override_path_heuristic_and_preserve_opt_outs() {
        use clap::Parser;
        let global = Args {
            config: "/etc/madmail/madmail.conf".into(),
            state_dir: "./data".into(),
            boot_once: false,
            json: false,
        };
        let base = [
            "install",
            "--simple",
            "--ip",
            "127.0.0.1",
            "--config-dir",
            "/var/xyzzy/etc/madmail",
            "--state-dir",
            "/var/xyzzy/lib/madmail",
            "--binary-path",
            "/var/xyzzy/bin/madmail",
        ];
        let mut args = InstallArgs::try_parse_from(base).unwrap();
        assert!(
            !InstallConfig::from_args(&global, &args)
                .unwrap()
                .system_install
        );
        args.system = true;
        args.skip_user = true;
        args.skip_systemd = true;
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert!(cfg.system_install && cfg.skip_user && cfg.skip_systemd);
        assert_eq!(cfg.binary_path, PathBuf::from("/var/xyzzy/bin/madmail"));
        assert!(!cfg.use_default_systemd_paths);
        args.binary_path = Some("relative/madmail".into());
        assert!(InstallConfig::from_args(&global, &args).is_err());
        args.binary_path = Some("/var/xyzzy/bin/madmail".into());
        args.state_dir = Some("/var/xyzzy/lib/mail data".into());
        assert!(InstallConfig::from_args(&global, &args).is_ok());
        args.state_dir = Some("/var/xyzzy/lib/madmail ".into());
        assert!(InstallConfig::from_args(&global, &args).is_err());
        args.state_dir = Some("/var/xyzzy/lib/madmail\\".into());
        assert!(InstallConfig::from_args(&global, &args).is_err());
        let local =
            InstallArgs::try_parse_from(["install", "--simple", "--ip", "127.0.0.1", "--local"])
                .unwrap();
        assert!(
            !InstallConfig::from_args(&global, &local)
                .unwrap()
                .system_install
        );
    }

    #[cfg(unix)]
    #[test]
    fn repair_modes_build_system_config_without_domain() {
        use clap::Parser;
        let global = Args {
            config: "/etc/madmail/madmail.conf".into(),
            state_dir: "./data".into(),
            boot_once: false,
            json: false,
        };
        for mode in ["--user-only", "--systemd-only"] {
            let mut args = InstallArgs::try_parse_from([
                "install",
                mode,
                "--config-dir",
                "/var/xyzzy/etc/madmail",
                "--state-dir",
                "/var/xyzzy/lib/madmail",
                "--binary-path",
                "/var/xyzzy/bin/madmail",
            ])
            .unwrap();
            let cfg = InstallConfig::from_args(&global, &args).unwrap();
            assert!(cfg.system_install, "{mode}");
            assert!(cfg.primary_domain.is_empty(), "{mode}");
            assert_eq!(cfg.state_dir, PathBuf::from("/var/xyzzy/lib/madmail"));
            // The config filename follows the executable name (the test binary here).
            assert!(cfg.config_path.starts_with("/var/xyzzy/etc/madmail"));
            assert_eq!(cfg.binary_path, PathBuf::from("/var/xyzzy/bin/madmail"));
            assert!(!cfg.use_default_systemd_paths, "{mode}");
            args.state_dir = Some("relative/state".into());
            let Err(err) = InstallConfig::from_args(&global, &args) else {
                panic!("{mode}: relative state dir accepted");
            };
            let err = err.to_string();
            assert!(err.contains("must be absolute"), "{mode}: {err}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn unix_system_mode_rejected_on_windows() {
        use clap::Parser;
        let args =
            InstallArgs::try_parse_from(["install", "--simple", "--ip", "127.0.0.1", "--system"])
                .unwrap();
        let global = Args {
            config: "config.toml".into(),
            state_dir: "data".into(),
            boot_once: false,
            json: false,
        };
        assert!(InstallConfig::from_args(&global, &args)
            .err()
            .unwrap()
            .to_string()
            .contains("Unix-only"));
    }

    /// Globally routable example IP for `--auto-ip-cert` (not a real deployment host).
    /// RFC 5737 addresses such as 203.0.113.50 are documentation-only and are rejected by ACME.
    const EXAMPLE_PUBLIC_IP: &str = "1.2.3.4";

    #[test]
    fn simple_ip_install_config_matches_madmail() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: false,
            simple: true,
            domain: None,
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: None,
            state_dir: None,
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: None,
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: false,
            no_turn: false,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: true,
            no_obtain_certificate: false,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert_eq!(cfg.primary_domain, format!("[{EXAMPLE_PUBLIC_IP}]"));
        assert_eq!(cfg.hostname, EXAMPLE_PUBLIC_IP);
        assert_eq!(cfg.public_ip, EXAMPLE_PUBLIC_IP);
        assert!(cfg
            .local_domains
            .contains(&format!("[{EXAMPLE_PUBLIC_IP}]")));
        assert!(cfg.turn_off_tls);
        let mut args_ip_cert = args.clone();
        args_ip_cert.auto_ip_cert = true;
        args_ip_cert.acme_email = Some("admin@example.com".into());
        let mut cfg_ip = InstallConfig::from_args(&global, &args_ip_cert).unwrap();
        resolve_tls_mode(&mut cfg_ip, &args_ip_cert).unwrap();
        assert_eq!(cfg_ip.tls_mode, "autocert");
        assert!(!cfg_ip.turn_off_tls);
        assert!(cfg.enable_ss);
        assert!(cfg.enable_turn);
        #[cfg(not(windows))]
        {
            assert!(cfg.cert_path.starts_with("/etc/madmail/certs"));
            assert!(
                cfg.state_dir.starts_with("/var/lib/"),
                "state_dir {:?}",
                cfg.state_dir
            );
            assert!(!cfg.state_dir.to_string_lossy().contains("./data"));
            assert!(cfg.system_install);
            assert!(cfg.use_default_systemd_paths);
        }
        #[cfg(windows)]
        {
            assert!(!cfg.system_install);
            assert!(
                cfg.config_dir.ends_with("Madmail\\config")
                    || cfg.config_dir.ends_with("Madmail/config"),
                "config_dir {:?}",
                cfg.config_dir
            );
            assert!(
                cfg.state_dir.ends_with("Madmail\\data") || cfg.state_dir.ends_with("Madmail/data"),
                "state_dir {:?}",
                cfg.state_dir
            );
            assert!(cfg.runtime_dir.contains("run"));
        }
        assert_eq!(cfg.language, "en");
    }

    #[test]
    fn default_install_paths_are_platform_specific() {
        let config = default_install_config_dir();
        let state = default_install_state_dir("madmail");
        #[cfg(not(windows))]
        {
            assert_eq!(config, PathBuf::from("/etc/madmail"));
            assert_eq!(state, PathBuf::from("/var/lib/madmail"));
        }
        #[cfg(windows)]
        {
            assert!(config.ends_with("Madmail\\config") || config.ends_with("Madmail/config"));
            assert!(state.ends_with("Madmail\\data") || state.ends_with("Madmail/data"));
        }
    }

    #[test]
    fn simple_install_custom_paths_are_not_system_install() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: false,
            simple: true,
            domain: None,
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: Some(PathBuf::from("/tmp/mm")),
            state_dir: Some(PathBuf::from("/tmp/sd")),
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: None,
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: false,
            no_turn: false,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: true,
            no_obtain_certificate: false,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert_eq!(cfg.state_dir, PathBuf::from("/tmp/sd"));
        assert_eq!(cfg.config_dir, PathBuf::from("/tmp/mm"));
        assert_eq!(
            cfg.config_path.parent().unwrap(),
            PathBuf::from("/tmp/mm").as_path()
        );
        assert!(cfg.cert_path.starts_with("/tmp/mm/certs"));
        assert!(cfg.paths_explicit);
        assert!(!cfg.use_default_systemd_paths);
        assert!(!cfg.system_install);
    }

    #[test]
    fn explicit_fhs_paths_use_custom_systemd_layout() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: false,
            simple: true,
            domain: None,
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: Some(PathBuf::from("/etc/madmail-custom")),
            state_dir: Some(PathBuf::from("/var/lib/madmail-custom")),
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: None,
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: false,
            no_turn: false,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: true,
            no_obtain_certificate: false,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert!(cfg.paths_explicit);
        assert!(!cfg.use_default_systemd_paths);
        assert!(cfg.system_install);
        #[cfg(unix)]
        {
            let unit = systemd::render_systemd_unit(&cfg);
            assert!(!unit.contains("StateDirectory="));
            assert!(unit.contains(&format!(
                "--config {} run --libexec {}",
                cfg.config_path.display(),
                cfg.state_dir.display()
            )));
            assert!(unit.contains("ReadWritePaths=/var/lib/madmail-custom /etc/madmail-custom"));
        }
    }

    #[test]
    #[cfg(unix)]
    fn default_install_uses_fhs_systemd_layout_despite_global_state_dir_default() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("/var/lib/madmail"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: false,
            simple: true,
            domain: None,
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: None,
            state_dir: None,
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: None,
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: false,
            no_turn: false,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: true,
            no_obtain_certificate: false,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert!(cfg.use_default_systemd_paths);
        let unit = systemd::render_systemd_unit(&cfg);
        assert!(unit.contains(&format!("StateDirectory={}", cfg.binary_name)));
        assert!(unit.contains(&format!("ConfigurationDirectory={}", cfg.binary_name)));
    }

    #[test]
    fn install_lang_flag_sets_config_language() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            lang: "fa".into(),
            ..InstallArgs {
                user_only: false,
                systemd_only: false,
                system: false,
                local: false,
                non_interactive: false,
                simple: true,
                domain: None,
                hostname: None,
                ip: Some(EXAMPLE_PUBLIC_IP.into()),
                config_dir: None,
                state_dir: None,
                tls_mode: None,
                cert_path: None,
                key_path: None,
                acme_email: None,
                enable_chatmail: false,
                enable_ss: false,
                enable_iroh: false,
                no_turn: false,
                turn_off_tls: false,
                dry_run: false,
                skip_systemd: false,
                skip_user: false,
                install_service: false,
                start_service: false,
                firewall: false,
                binary_path: None,
                obtain_certificate: true,
                no_obtain_certificate: false,
                cert_only: false,
                http_listen: "0.0.0.0:80".into(),
                auto_ip_cert: false,
                lang: "en".into(),
            }
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert_eq!(cfg.language, "fa");
        let conf = render_maddy_conf(&cfg);
        assert!(conf.contains("language fa"));
    }

    /// Fresh-install regression (#219 review): the generated configuration keeps
    /// listener lines, `alpn_*`, TURN, Shadowsocks and Iroh directives, and none of
    /// them may lock the database-backed CLI settings.
    #[tokio::test]
    async fn generated_config_keeps_cli_settings_writable() {
        use crate::ctl::dispatch;
        use crate::ctl::test_harness::{parse_cli_with_config, setup_ctl_env};
        use chatmail_db::{get_setting, settings_keys};

        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: true,
            simple: true,
            domain: None,
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: None,
            state_dir: None,
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: None,
            enable_chatmail: true,
            enable_ss: true,
            enable_iroh: true,
            no_turn: false,
            turn_off_tls: false,
            dry_run: true,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: false,
            no_obtain_certificate: true,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let mut cfg = InstallConfig::from_args(&global, &args).unwrap();
        cfg.turn_secret = "generated-turn-secret".into();
        cfg.ss_password = "generated-ss-password".into();
        assert!(cfg.enable_turn && cfg.enable_ss && cfg.enable_iroh && cfg.enable_chatmail);
        // Keep the test inside its temporary state directory.
        let conf: String = render_maddy_conf(&cfg)
            .lines()
            .filter(|l| !l.starts_with("state_dir") && !l.starts_with("runtime_dir"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(conf.contains("smtp tcp://0.0.0.0:25"));
        assert!(conf.contains("alpn_imap"));
        // An install from an older template had these lines uncommented.
        let legacy = conf
            .replace("# retention 24h", "retention 24h")
            .replace("# appendlimit 100M", "appendlimit 100M")
            .replace("# max_message_size 100M", "max_message_size 100M")
            .replace("# language en", "language en")
            .replace("# turn_enable yes", "turn_enable yes");
        for text in [&conf, &legacy] {
            let parsed = chatmail_config::parse_maddy_config(text).unwrap();
            assert!(
                parsed.deployment_policy().unwrap().0.is_empty(),
                "generated config must not lock settings"
            );
        }

        let (dir, _args, _db, pool) = setup_ctl_env().await;
        let path = dir.path().join("madmail.conf");
        std::fs::write(&path, &legacy).unwrap();
        for (argv, key, value) in [
            (
                &["port", "smtp", "set", "2525"][..],
                settings_keys::SMTP_PORT,
                "2525",
            ),
            (
                &["port", "smtp", "local"][..],
                settings_keys::SMTP_LOCAL_ONLY,
                "true",
            ),
            (
                &["port", "imap", "set", "1143"][..],
                settings_keys::IMAP_PORT,
                "1143",
            ),
            (
                &["port", "https", "set", "8443"][..],
                settings_keys::HTTPS_PORT,
                "8443",
            ),
            (
                &["port", "turn", "set", "3479"][..],
                settings_keys::TURN_PORT,
                "3479",
            ),
            (
                &["port", "turn", "local"][..],
                settings_keys::TURN_LOCAL_ONLY,
                "true",
            ),
            (
                &["port", "iroh", "set", "3341"][..],
                settings_keys::IROH_PORT,
                "3341",
            ),
            (
                &["port", "shadowsocks", "set", "8389"][..],
                settings_keys::SS_PORT,
                "8389",
            ),
            (
                &["port", "http", "disable"][..],
                settings_keys::HTTP_ENABLED,
                "false",
            ),
            (
                &["shared-port", "disable", "imap"][..],
                settings_keys::SHARED_PORT_IMAP,
                "false",
            ),
            (
                &["proxy", "password", "set", "new-pass"][..],
                settings_keys::SS_PASSWORD,
                "new-pass",
            ),
            (
                &["proxy", "cipher", "set", "chacha20-ietf-poly1305"][..],
                settings_keys::SS_CIPHER,
                "chacha20-ietf-poly1305",
            ),
            (
                &["message-size", "set", "20M"][..],
                settings_keys::APPENDLIMIT,
                "20M",
            ),
            (
                &["language", "set", "fa"][..],
                settings_keys::LANGUAGE,
                "fa",
            ),
        ] {
            let cli = parse_cli_with_config(dir.path(), &path, argv);
            dispatch(&cli)
                .await
                .unwrap_or_else(|e| panic!("{argv:?}: {e}"));
            assert_eq!(
                get_setting(&pool, key).await.unwrap().as_deref(),
                Some(value),
                "{argv:?}"
            );
        }
        let cli = parse_cli_with_config(dir.path(), &path, &["port", "smtp", "reset"]);
        dispatch(&cli).await.unwrap();
        assert!(get_setting(&pool, settings_keys::SMTP_PORT)
            .await
            .unwrap()
            .is_none());

        // The legacy `retention 24h` line does not override the database value.
        chatmail_db::set_setting(&pool, settings_keys::MESSAGE_RETENTION_ENABLED, "true")
            .await
            .unwrap();
        chatmail_db::set_setting(&pool, settings_keys::MESSAGE_RETENTION, "7d")
            .await
            .unwrap();
        let parsed = chatmail_config::parse_maddy_config(&legacy).unwrap();
        let service_pool = pool
            .clone()
            .with_policy(parsed.deployment_policy().unwrap());
        let retention = chatmail_db::effective_message_retention(&service_pool)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(retention.as_secs(), 7 * 86_400);

        // An explicit settings value still protects exactly that key.
        let protected = dir.path().join("protected.conf");
        std::fs::write(
            &protected,
            format!("{legacy}settings {{\n    smtp_port 2525\n}}\n"),
        )
        .unwrap();
        let cli = parse_cli_with_config(dir.path(), &protected, &["port", "smtp", "set", "2526"]);
        let err = dispatch(&cli).await.unwrap_err().to_string();
        assert!(err.contains("configuration_locked"), "{err}");
        assert!(get_setting(&pool, settings_keys::SMTP_PORT)
            .await
            .unwrap()
            .is_none());
        let cli = parse_cli_with_config(dir.path(), &protected, &["port", "smtp", "public"]);
        dispatch(&cli).await.unwrap();
    }

    #[test]
    fn simple_domain_install_config() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: false,
            simple: true,
            domain: Some("mail.example.org".into()),
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: None,
            state_dir: None,
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: Some("admin@example.com".into()),
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: false,
            no_turn: false,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: true,
            no_obtain_certificate: false,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert_eq!(cfg.primary_domain, "mail.example.org");
        assert_eq!(cfg.hostname, "mail.example.org");
        assert_eq!(cfg.public_ip, EXAMPLE_PUBLIC_IP);
        assert_eq!(cfg.local_domains, "$(primary_domain)");
        assert!(!cfg.turn_off_tls);
        assert!(cfg.enable_chatmail);
        let mut cfg = cfg;
        resolve_tls_mode(&mut cfg, &args).unwrap();
        assert_eq!(cfg.tls_mode, "autocert");
    }

    /// Explicit `--ip` must win over DNS auto-detect so IPv6-only / dual-stack
    /// operators can still force AAAA when desired (#132).
    #[test]
    fn domain_install_explicit_ipv6_ip_overrides_auto_detect() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        const IPV6: &str = "2606:4700:4700::1111";
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: true,
            simple: true,
            domain: Some("mail.example.org".into()),
            hostname: None,
            ip: Some(IPV6.into()),
            config_dir: Some(PathBuf::from("/tmp/madmail-ipv6-override")),
            state_dir: Some(PathBuf::from("/tmp/madmail-ipv6-override-state")),
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: Some("admin@example.com".into()),
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: false,
            no_turn: false,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: true,
            skip_user: true,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: false,
            no_obtain_certificate: true,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert_eq!(cfg.public_ip, IPV6);
        let conf = super::config::render_maddy_conf(&cfg);
        assert!(
            conf.contains(&format!("$(public_ip) = {IPV6}")),
            "public_ip macro missing: {conf}"
        );
        assert!(
            conf.contains(&format!("relay_ip {IPV6}")),
            "TURN relay_ip should use explicit IPv6: {conf}"
        );
        // Metrics must remain opt-in in the generated config.
        let parsed = chatmail_config::parse_maddy_config(&conf).expect("generated config parses");
        assert_eq!(parsed.openmetrics_listen, None);
    }

    #[test]
    fn simple_domain_rejects_ip_literal() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            simple: true,
            domain: Some(EXAMPLE_PUBLIC_IP.into()),
            ..InstallArgs {
                user_only: false,
                systemd_only: false,
                system: false,
                local: false,
                non_interactive: false,
                simple: false,
                domain: None,
                hostname: None,
                ip: None,
                config_dir: None,
                state_dir: None,
                tls_mode: None,
                cert_path: None,
                key_path: None,
                acme_email: None,
                enable_chatmail: false,
                enable_ss: false,
                enable_iroh: false,
                no_turn: false,
                turn_off_tls: false,
                dry_run: false,
                skip_systemd: false,
                skip_user: false,
                install_service: false,
                start_service: false,
                firewall: false,
                binary_path: None,
                obtain_certificate: true,
                no_obtain_certificate: false,
                cert_only: false,
                http_listen: "0.0.0.0:80".into(),
                auto_ip_cert: false,
                lang: "en".into(),
            }
        };
        assert!(InstallConfig::from_args(&global, &args).is_err());
    }

    #[test]
    fn effective_obtain_certificate_defaults_on() {
        let args = InstallArgs {
            obtain_certificate: false,
            no_obtain_certificate: false,
            ..InstallArgs {
                user_only: false,
                systemd_only: false,
                system: false,
                local: false,
                non_interactive: false,
                simple: true,
                domain: None,
                hostname: None,
                ip: Some(EXAMPLE_PUBLIC_IP.into()),
                config_dir: None,
                state_dir: None,
                tls_mode: None,
                cert_path: None,
                key_path: None,
                acme_email: None,
                enable_chatmail: false,
                enable_ss: false,
                enable_iroh: false,
                no_turn: false,
                turn_off_tls: false,
                dry_run: false,
                skip_systemd: false,
                skip_user: false,
                install_service: false,
                start_service: false,
                firewall: false,
                binary_path: None,
                obtain_certificate: true,
                no_obtain_certificate: false,
                cert_only: false,
                http_listen: "0.0.0.0:80".into(),
                auto_ip_cert: false,
                lang: "en".into(),
            }
        };
        assert!(effective_obtain_certificate(&args));
        let mut skip = args.clone();
        skip.no_obtain_certificate = true;
        assert!(!effective_obtain_certificate(&skip));
    }

    #[test]
    fn install_rejects_unknown_lang() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            lang: "de".into(),
            ..InstallArgs {
                user_only: false,
                systemd_only: false,
                system: false,
                local: false,
                non_interactive: false,
                simple: true,
                domain: None,
                hostname: None,
                ip: Some(EXAMPLE_PUBLIC_IP.into()),
                config_dir: None,
                state_dir: None,
                tls_mode: None,
                cert_path: None,
                key_path: None,
                acme_email: None,
                enable_chatmail: false,
                enable_ss: false,
                enable_iroh: false,
                no_turn: false,
                turn_off_tls: false,
                dry_run: false,
                skip_systemd: false,
                skip_user: false,
                install_service: false,
                start_service: false,
                firewall: false,
                binary_path: None,
                obtain_certificate: true,
                no_obtain_certificate: false,
                cert_only: false,
                http_listen: "0.0.0.0:80".into(),
                auto_ip_cert: false,
                lang: "en".into(),
            }
        };
        assert!(InstallConfig::from_args(&global, &args).is_err());
    }

    #[test]
    fn no_turn_disables_turn_in_install_config() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: false,
            simple: true,
            domain: None,
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: None,
            state_dir: None,
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: None,
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: false,
            no_turn: true,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: false,
            no_obtain_certificate: true,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert!(!cfg.enable_turn);
        let conf = render_maddy_conf(&cfg);
        assert!(!conf.contains("turn_enable yes"), "{conf}");
    }

    #[test]
    fn enable_iroh_adds_imap_relay_url() {
        let global = Args {
            config: PathBuf::from("/etc/madmail/madmail.conf"),
            state_dir: PathBuf::from("./data"),
            boot_once: false,
            json: false,
        };
        let args = InstallArgs {
            user_only: false,
            systemd_only: false,
            system: false,
            local: false,
            non_interactive: true,
            simple: true,
            domain: None,
            hostname: None,
            ip: Some(EXAMPLE_PUBLIC_IP.into()),
            config_dir: None,
            state_dir: None,
            tls_mode: None,
            cert_path: None,
            key_path: None,
            acme_email: None,
            enable_chatmail: false,
            enable_ss: false,
            enable_iroh: true,
            no_turn: false,
            turn_off_tls: false,
            dry_run: false,
            skip_systemd: false,
            skip_user: false,
            install_service: false,
            start_service: false,
            firewall: false,
            binary_path: None,
            obtain_certificate: true,
            no_obtain_certificate: false,
            cert_only: false,
            http_listen: "0.0.0.0:80".into(),
            auto_ip_cert: false,
            lang: "en".into(),
        };
        let cfg = InstallConfig::from_args(&global, &args).unwrap();
        assert!(cfg.enable_iroh);
        let conf = render_maddy_conf(&cfg);
        assert!(conf.contains("iroh_relay_url http://$(public_ip):3340"));
    }

    /// Unprivileged install steps (no service account): what lands on disk.
    #[cfg(unix)]
    mod local_install_steps {
        use super::*;
        use clap::Parser;
        use std::os::unix::fs::PermissionsExt;

        fn local_cfg(root: &std::path::Path) -> InstallConfig {
            let global = Args {
                config: root.join("etc/madmail.conf"),
                state_dir: root.join("state"),
                boot_once: false,
                json: false,
            };
            let etc = root.join("etc");
            let state = root.join("state");
            let bin = root.join("bin/madmail");
            let args = InstallArgs::try_parse_from([
                "install",
                "--local",
                "--domain",
                "mail.example.org",
                "--ip",
                "127.0.0.1",
                "--config-dir",
                etc.to_str().unwrap(),
                "--state-dir",
                state.to_str().unwrap(),
                "--binary-path",
                bin.to_str().unwrap(),
            ])
            .unwrap();
            let cfg = InstallConfig::from_args(&global, &args).unwrap();
            assert!(!cfg.system_install);
            cfg
        }

        fn mode(path: &std::path::Path) -> u32 {
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn create_directories_builds_the_state_layout() {
            let dir = tempfile::tempdir().unwrap();
            let cfg = local_cfg(dir.path());
            create_directories(&cfg, None).unwrap();
            for sub in ["", "messages", "remote_queue", "autocert", "dkim"] {
                assert!(cfg.state_dir.join(sub).is_dir(), "missing state/{sub}");
            }
            assert!(cfg.config_path.parent().unwrap().is_dir());
            assert!(cfg.cert_path.parent().unwrap().is_dir());
            // Only a system install claims the state directory with a marker.
            assert!(!cfg.state_dir.join(system::STATE_MARKER).exists());
            // Re-running over an existing tree is fine.
            create_directories(&cfg, None).unwrap();
        }

        #[test]
        fn system_install_without_an_account_marks_a_new_state_dir_once() {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = local_cfg(dir.path());
            cfg.system_install = true;
            create_directories(&cfg, None).unwrap();
            let marker = cfg.state_dir.join(system::STATE_MARKER);
            assert!(marker.is_file());
            assert_eq!(mode(&marker), 0o644);
            // The marker is written only when the directory is new.
            create_directories(&cfg, None).unwrap();

            let other = tempfile::tempdir().unwrap();
            let mut existing = local_cfg(other.path());
            existing.system_install = true;
            std::fs::create_dir_all(&existing.state_dir).unwrap();
            create_directories(&existing, None).unwrap();
            assert!(
                !existing.state_dir.join(system::STATE_MARKER).exists(),
                "a pre-existing directory is not claimed"
            );
        }

        #[test]
        fn create_directories_reports_the_path_it_cannot_create() {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = local_cfg(dir.path());
            let blocker = dir.path().join("file");
            std::fs::write(&blocker, b"x").unwrap();
            cfg.state_dir = blocker.join("state");
            let err = create_directories(&cfg, None).unwrap_err().to_string();
            assert!(err.contains("mkdir"), "{err}");
            assert!(err.contains(&cfg.state_dir.display().to_string()), "{err}");
        }

        #[test]
        fn write_config_renders_with_mode_0640_and_refuses_symlinks() {
            let dir = tempfile::tempdir().unwrap();
            let cfg = local_cfg(dir.path());
            write_config(&cfg, None).unwrap();
            assert_eq!(
                std::fs::read_to_string(&cfg.config_path).unwrap(),
                render_maddy_conf(&cfg)
            );
            assert_eq!(mode(&cfg.config_path), 0o640);

            // An existing, looser file is truncated and tightened.
            std::fs::write(&cfg.config_path, "x".repeat(100_000)).unwrap();
            std::fs::set_permissions(&cfg.config_path, std::fs::Permissions::from_mode(0o666))
                .unwrap();
            write_config(&cfg, None).unwrap();
            assert_eq!(mode(&cfg.config_path), 0o640);
            assert_eq!(
                std::fs::read_to_string(&cfg.config_path).unwrap(),
                render_maddy_conf(&cfg)
            );

            // A symlink at the config path is not followed.
            let target = dir.path().join("elsewhere.conf");
            std::fs::write(&target, "keep").unwrap();
            std::fs::remove_file(&cfg.config_path).unwrap();
            std::os::unix::fs::symlink(&target, &cfg.config_path).unwrap();
            let err = write_config(&cfg, None).unwrap_err().to_string();
            assert!(
                err.contains(&format!("write {}", cfg.config_path.display())),
                "{err}"
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        }

        #[test]
        fn ensure_secrets_fills_only_enabled_empty_secrets() {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = local_cfg(dir.path());
            cfg.enable_ss = false;
            cfg.ss_password.clear();
            cfg.enable_turn = false;
            cfg.turn_secret.clear();
            ensure_secrets(&mut cfg).unwrap();
            assert!(cfg.ss_password.is_empty() && cfg.turn_secret.is_empty());

            cfg.enable_ss = true;
            cfg.enable_turn = true;
            ensure_secrets(&mut cfg).unwrap();
            for secret in [&cfg.ss_password, &cfg.turn_secret] {
                // 16 random bytes, URL-safe base64 without padding.
                assert_eq!(secret.len(), 22, "{secret}");
                assert!(secret
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
            }
            assert_ne!(cfg.ss_password, cfg.turn_secret);

            let (ss, turn) = (cfg.ss_password.clone(), cfg.turn_secret.clone());
            ensure_secrets(&mut cfg).unwrap();
            assert_eq!(
                (cfg.ss_password.as_str(), cfg.turn_secret.as_str()),
                (ss.as_str(), turn.as_str())
            );
        }

        #[test]
        fn generate_dkim_keys_creates_a_stable_key_pair() {
            use chatmail_delivery::dkim::{private_key_path, public_txt_path, DKIM_SELECTOR};
            let dir = tempfile::tempdir().unwrap();
            let cfg = local_cfg(dir.path());
            create_directories(&cfg, None).unwrap();
            generate_dkim_keys(&cfg, None);
            let private = private_key_path(&cfg.state_dir, DKIM_SELECTOR);
            let txt = public_txt_path(&cfg.state_dir, DKIM_SELECTOR);
            let key = std::fs::read(&private).unwrap();
            assert!(String::from_utf8_lossy(&key).contains("PRIVATE KEY"));
            assert!(std::fs::read_to_string(&txt).unwrap().contains("p="));
            // A second install keeps the published key.
            generate_dkim_keys(&cfg, None);
            assert_eq!(std::fs::read(&private).unwrap(), key);
        }

        #[tokio::test]
        async fn seed_install_language_stores_the_language_in_the_state_database() {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = local_cfg(dir.path());
            cfg.language = "fa".into();
            create_directories(&cfg, None).unwrap();
            seed_install_language(&cfg, None).await.unwrap();

            let app_config = AppConfig {
                state_dir: Some(cfg.state_dir.clone()),
                ..Default::default()
            };
            let database = effective_database_config(&cfg.state_dir, &app_config);
            let pool = init_db_from_config(&database).await.unwrap();
            assert_eq!(
                chatmail_db::get_setting(&pool, settings_keys::LANGUAGE)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("fa")
            );
        }

        #[test]
        fn install_state_dir_prefers_explicit_then_fhs_then_global() {
            let explicit =
                InstallArgs::try_parse_from(["install", "--state-dir", "/srv/s"]).unwrap();
            let plain = InstallArgs::try_parse_from(["install"]).unwrap();
            let simple = InstallArgs::try_parse_from(["install", "--simple"]).unwrap();
            let global = |state: &str| Args {
                config: "/x/madmail.conf".into(),
                state_dir: state.into(),
                boot_once: false,
                json: false,
            };
            let other = std::path::Path::new("/opt/conf");
            let etc = std::path::Path::new("/etc/madmail");
            let resolve = |g: &Args, a: &InstallArgs, c: &std::path::Path| {
                resolve_install_state_dir("madmail", g, a, c)
            };
            assert_eq!(
                resolve(&global("/g"), &explicit, etc),
                PathBuf::from("/srv/s")
            );
            assert_eq!(
                resolve(&global("/g"), &plain, etc),
                PathBuf::from("/var/lib/madmail")
            );
            assert_eq!(
                resolve(&global("/g"), &simple, other),
                PathBuf::from("/var/lib/madmail")
            );
            assert_eq!(
                resolve(&global("./data"), &plain, other),
                PathBuf::from("/var/lib/madmail")
            );
            assert_eq!(resolve(&global("/g"), &plain, other), PathBuf::from("/g"));

            // A directory that already holds a dev database is never reused for an install.
            let dev = tempfile::tempdir().unwrap();
            std::fs::write(dev.path().join("admin_token"), "t").unwrap();
            let dev_global = global(dev.path().to_str().unwrap());
            assert_eq!(
                resolve(&dev_global, &plain, other),
                PathBuf::from("/var/lib/madmail")
            );
        }
    }
}
