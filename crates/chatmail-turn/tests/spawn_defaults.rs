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

//! Starting TURN with default options: env-driven debug flags, binding every
//! interface for an unspecified listen address, and a busy port. This file
//! sets environment variables, so it holds a single test.

use std::net::{SocketAddr, UdpSocket};

use chatmail_turn::{
    spawn_turn_server, spawn_turn_server_with_opts, turn_debug_from_env,
    turn_force_relay_test_from_env, TurnSpawnOpts,
};

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn default_options_env_flags_and_bind_errors() {
    for (value, want) in [
        ("1", true),
        ("Enabled", true),
        (" yes ", true),
        ("t", true),
        ("0", false),
        ("off", false),
        ("", false),
    ] {
        std::env::set_var("CHATMAIL_TURN_DEBUG", value);
        assert_eq!(turn_debug_from_env(), want, "{value:?}");
    }
    std::env::remove_var("CHATMAIL_TURN_DEBUG");
    assert!(!turn_debug_from_env());

    std::env::set_var("CHATMAIL_TURN_DEBUG", "true");
    let opts = TurnSpawnOpts::default();
    assert!(opts.debug);
    assert_eq!(opts.test_relay_only, turn_force_relay_test_from_env());
    assert!(opts.relay_port_min <= opts.relay_port_max);

    // An unspecified address binds each non-loopback interface (or the
    // wildcard when there is none).
    let port = free_udp_port();
    let external: SocketAddr = "203.0.113.10:3478".parse().unwrap();
    let handle = spawn_turn_server(
        "secret",
        "example.org",
        format!("0.0.0.0:{port}").parse().unwrap(),
        external,
    )
    .await
    .unwrap();
    drop(handle);

    // Debug logging path with a specific address.
    let port = free_udp_port();
    let listen: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let handle =
        spawn_turn_server_with_opts("secret", "example.org", listen, external, opts.clone())
            .await
            .unwrap();

    // A second server on the same port cannot bind.
    let err = spawn_turn_server_with_opts("secret", "example.org", listen, external, opts)
        .await
        .err()
        .unwrap();
    assert!(format!("{err:#}").contains("bind TURN UDP"), "{err:#}");
    drop(handle);
    std::env::remove_var("CHATMAIL_TURN_DEBUG");
}
