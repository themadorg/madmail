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

use chatmail_config::{Cli, Command};
use chatmail_types::{ChatmailError, Result};

use chatmail_db::settings_keys;

use super::{
    accounts, admin_api, admin_token, admin_web, blocklist_cmd, certificate, db, delete_cmd, dkim,
    docs, endpoint_cache, federation, firewall_cmd, html, install, iroh, language, legacy_migrate,
    message_size, monitor, openrelay, port, proxy, push, queue_cmd, registration,
    registration_tokens, reload, service_cmd, service_toggle, shared_port, sharing, status_cmd,
    tasks, uninstall, version, versions_cmd, webmail_cors,
};

pub async fn dispatch(cli: &Cli) -> Result<()> {
    match &cli.command {
        None | Some(Command::Run) => Err(ChatmailError::config(
            "internal error: dispatch called for server run",
        )),
        Some(Command::Upgrade {
            path_or_url,
            accept_unsafe_https,
            approve_unverified,
        })
        | Some(Command::Update {
            path_or_url,
            accept_unsafe_https,
            approve_unverified,
        }) => {
            // Blocking HTTP download + filesystem replace must not run on the async
            // runtime (reqwest::blocking creates its own runtime).
            let path = path_or_url.clone();
            let accept_unsafe_https = *accept_unsafe_https;
            let approve_unverified = *approve_unverified;
            let args = cli.args.clone();
            tokio::task::spawn_blocking(move || {
                crate::upgrade::upgrade_command(
                    &path,
                    &args,
                    accept_unsafe_https,
                    approve_unverified,
                )
            })
            .await
            .map_err(|e| ChatmailError::config(format!("upgrade task failed: {e}")))?
        }
        Some(Command::LegacyMigrate) => {
            let args = cli.args.clone();
            tokio::task::spawn_blocking(move || legacy_migrate::legacy_migrate(&args))
                .await
                .map_err(|e| ChatmailError::config(format!("legacy-migrate task failed: {e}")))?
        }
        Some(Command::AdminToken { raw, no_qr }) => {
            admin_token::admin_token(&cli.args, *raw, *no_qr).await
        }
        Some(Command::AdminApi { cmd }) => admin_api::admin_api(&cli.args, cmd).await,
        Some(Command::AdminWeb { cmd }) => admin_web::admin_web(&cli.args, cmd).await,
        Some(Command::Version) => version::print_version(&cli.args),
        Some(Command::Install(args)) => install::install(&cli.args, args.as_ref()).await,
        Some(Command::Certificate { cmd }) => certificate::certificate(&cli.args, cmd).await,
        Some(Command::Accounts(cmd)) => accounts::accounts(&cli.args, cmd).await,
        Some(Command::BanList) => accounts::ban_list(&cli.args).await,
        Some(Command::Blocklist(cmd)) => blocklist_cmd::blocklist(&cli.args, cmd).await,
        Some(Command::CreateUser { json_only }) => {
            accounts::create_user(&cli.args, *json_only).await
        }
        Some(Command::Delete {
            username,
            yes,
            reason,
        }) => delete_cmd::delete(&cli.args, username, *yes, reason).await,
        Some(Command::HtmlExport { dest }) => html::html_export(&cli.args, dest).await,
        Some(Command::HtmlServe { www_dir }) => html::html_serve(&cli.args, www_dir).await,
        Some(Command::HtmlMigrate { yes }) => html::html_migrate(&cli.args, *yes).await,
        Some(Command::Language { command }) => {
            language::language(&cli.args, command.as_ref()).await
        }
        Some(Command::MessageSize { cmd }) => {
            message_size::message_size(&cli.args, cmd.as_ref()).await
        }
        Some(Command::Registration(cmd)) => registration::registration(&cli.args, cmd).await,
        Some(Command::Openrelay(cmd)) => openrelay::openrelay(&cli.args, cmd).await,
        Some(Command::SharedPort(cmd)) => shared_port::shared_port(&cli.args, cmd).await,
        Some(Command::WebsocketBridge(cmd)) => {
            service_toggle::run(
                &cli.args,
                "websocket-bridge",
                |config| config.websocket_bridge_enabled,
                settings_keys::WEBSOCKET_BRIDGE_ENABLED,
                "WebSocket mail bridge",
                cmd,
            )
            .await
        }
        Some(Command::Webimap(cmd)) => {
            service_toggle::run(
                &cli.args,
                "webimap",
                |_| false,
                settings_keys::WEBIMAP_ENABLED,
                "WebIMAP HTTP API",
                cmd,
            )
            .await
        }
        Some(Command::Websmtp(cmd)) => {
            service_toggle::run(
                &cli.args,
                "websmtp",
                |_| false,
                settings_keys::WEBSMTP_ENABLED,
                "WebSMTP HTTP send API",
                cmd,
            )
            .await
        }
        Some(Command::WebmailCors { cmd }) => {
            webmail_cors::webmail_cors(&cli.args, cmd.as_ref()).await
        }
        Some(Command::Push(cmd)) => push::push(&cli.args, cmd).await,
        Some(Command::Proxy { cmd }) => proxy::proxy(&cli.args, cmd.as_ref()).await,
        Some(Command::Iroh { cmd }) => iroh::iroh(&cli.args, cmd.as_ref()).await,
        Some(Command::Federation(cmd)) => federation::federation(&cli.args, cmd).await,
        Some(Command::Dkim { cmd }) => dkim::dkim(&cli.args, cmd.as_ref()).await,
        Some(Command::RegistrationTokens(cmd)) => {
            registration_tokens::registration_tokens(&cli.args, cmd).await
        }
        Some(Command::Sharing(cmd)) => sharing::sharing(&cli.args, cmd).await,
        Some(Command::Db(cmd)) => db::db(&cli.args, cmd).await,
        Some(Command::Monitor {
            cmd,
            interval,
            count,
            addr,
            username,
            password,
        }) => match cmd {
            Some(cmd) => {
                monitor::configure(&cli.args, cmd, username.as_deref(), password.as_deref())
            }
            None => {
                monitor::monitor(
                    &cli.args,
                    *interval,
                    *count,
                    addr.as_deref(),
                    username.as_deref(),
                    password.as_deref(),
                )
                .await
            }
        },
        Some(Command::Status { details }) => status_cmd::status(&cli.args, *details).await,
        Some(Command::Uninstall(flags)) => uninstall::uninstall(&cli.args, flags).await,
        Some(Command::Service(cmd)) => service_cmd::service(&cli.args, cmd).await,
        Some(Command::Firewall(cmd)) => firewall_cmd::firewall(&cli.args, cmd).await,
        Some(Command::EndpointCache(cmd)) => endpoint_cache::endpoint_cache(&cli.args, cmd).await,
        Some(Command::Port(cmd)) => port::port(&cli.args, cmd).await,
        Some(Command::Reload { url, insecure }) => {
            reload::reload(&cli.args, url.as_deref(), *insecure).await
        }
        Some(Command::Tasks(cmd)) => tasks::tasks(&cli.args, cmd).await,
        Some(Command::Queue { cmd }) => queue_cmd::queue_cmd(&cli.args, cmd.as_ref()).await,
        Some(Command::Completion(shell)) => docs::print_completion(shell),
        Some(Command::GenerateMan) => docs::print_generate_man(&cli.args),
        Some(Command::GenerateFishCompletion) => docs::print_generate_fish_completion(&cli.args),
        Some(Command::Versions(cmd)) => versions_cmd::versions(&cli.args, cmd).await,
        Some(cmd) => not_implemented(cmd),
    }
}

fn not_implemented(cmd: &Command) -> Result<()> {
    let name = command_name(cmd);
    Err(ChatmailError::config(format!(
        "'madmail {name}' is not implemented in madmail-v2 yet.\n\
         See docs/TDD/14-cli-tools.md and context/madmail/docs/chatmail/commands.md.\n\
         Implemented: run, upgrade, update, version, admin-token, admin-api, admin-web, install, certificate, \
         accounts, ban-list, blocklist, create-user, delete, registration, openrelay, language, \
         html-export, html-serve, html-migrate, webimap, websmtp, websocket-bridge, webmail-cors, push, federation, registration-tokens, sharing, \
         monitor, status, uninstall, service, firewall, endpoint-cache, port, proxy, iroh, dkim, db, reload, message-size, tasks, queue, versions, legacy-migrate, completion"
    )))
}

fn command_name(cmd: &Command) -> &'static str {
    match cmd {
        Command::Run => "run",
        Command::Upgrade { .. } => "upgrade",
        Command::Update { .. } => "update",
        Command::LegacyMigrate => "legacy-migrate",
        Command::Versions(_) => "versions",
        Command::AdminToken { .. } => "admin-token",
        Command::AdminApi { .. } => "admin-api",
        Command::AdminWeb { .. } => "admin-web",
        Command::Version => "version",
        Command::Accounts { .. } => "accounts",
        Command::BanList => "ban-list",
        Command::Blocklist { .. } => "blocklist",
        Command::CreateUser { .. } => "create-user",
        Command::Delete { .. } => "delete",
        Command::EndpointCache(_) => "endpoint-cache",
        Command::Exchanger => "exchanger",
        Command::Federation { .. } => "federation",
        Command::Dkim { .. } => "dkim",
        Command::Hash => "hash",
        Command::HtmlExport { .. } => "html-export",
        Command::HtmlServe { .. } => "html-serve",
        Command::HtmlMigrate { .. } => "html-migrate",
        Command::ImapMboxes => "imap-mboxes",
        Command::ImapMsgs => "imap-msgs",
        Command::ImapAcct => "imap-acct",
        Command::Install { .. } => "install",
        Command::Certificate { cmd: _ } => "certificate",
        Command::Language { .. } => "language",
        Command::Registration { .. } => "registration",
        Command::Openrelay { .. } => "openrelay",
        Command::SharedPort { .. } => "shared-port",
        Command::MigratePgpConfig => "migrate-pgp-config",
        Command::Monitor { .. } => "monitor",
        Command::Status { .. } => "status",
        Command::Port(_) => "port",
        Command::Queue { .. } => "queue",
        Command::RegistrationTokens { .. } => "registration-tokens",
        Command::Reload { .. } => "reload",
        Command::Sharing { .. } => "sharing",
        Command::Db(_) => "db",
        Command::SubmissionAccess => "submission-access",
        Command::Uninstall { .. } => "uninstall",
        Command::Service { .. } => "service",
        Command::Firewall { .. } => "firewall",
        Command::Creds => "creds",
        Command::WebsocketBridge { .. } => "websocket-bridge",
        Command::Webimap { .. } => "webimap",
        Command::Websmtp { .. } => "websmtp",
        Command::WebmailCors { .. } => "webmail-cors",
        Command::Push { .. } => "push",
        Command::Proxy { .. } => "proxy",
        Command::Iroh { .. } => "iroh",
        Command::MessageSize { .. } => "message-size",
        Command::Tasks { .. } => "tasks",
        Command::Completion { .. } => "completion",
        Command::GenerateMan => "generate-man",
        Command::GenerateFishCompletion => "generate-fish-completion",
    }
}
