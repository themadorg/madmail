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

//! Operator CLI (Madmail `internal/cli/ctl` parity).

mod account_ops;
mod accounts;
mod admin_api;
mod admin_login_qr;
mod admin_token;
mod admin_url;
mod admin_web;
mod blocklist_cmd;
mod certificate;
mod context;
mod db;
mod delete_cmd;
mod dispatch;
mod dkim;
mod docs;
mod endpoint_cache;
mod federation;
mod firewall_cmd;
mod host_paths;
mod html;
mod install;
mod iroh;
mod language;
mod legacy_migrate;
mod message_size;
mod monitor;
mod openrelay;
mod output;
mod port;
mod proxy;
mod push;
mod queue_cmd;
mod registration;
mod registration_tokens;
mod reload;
mod request_reload;
#[cfg(unix)]
mod secure_fs;
mod service_cmd;
mod service_toggle;
mod shared_port;
mod sharing;
mod status_cmd;
mod tasks;
mod uninstall;
pub(crate) mod util;
mod version;
mod versions_cmd;
mod webmail_cors;

#[cfg(test)]
mod dispatch_tests;
#[cfg(test)]
mod ops_tests;
#[cfg(test)]
mod test_harness;

pub use admin_token::admin_token;
pub use dispatch::dispatch;
pub use docs::{argv_binary_name, install_cli_docs};
pub use output::{print_error_json, CtlOut};
pub use service_cmd::{argv_has_service_flag, argv_without_service_flag};
pub use version::{print_version, retain_build_version_marker};
