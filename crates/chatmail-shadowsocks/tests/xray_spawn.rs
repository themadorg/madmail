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

//! WS/gRPC transports start an `xray` child found on PATH. A stub script
//! stands in for xray and records the config it was given. This test file
//! changes PATH, so it holds a single test.

#![cfg(unix)]

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use chatmail_shadowsocks::{spawn_shadowsocks_server, ShadowsocksRuntime};

fn runtime(
    port: u16,
    cipher: &str,
    cert: &std::path::Path,
    key: &std::path::Path,
) -> ShadowsocksRuntime {
    ShadowsocksRuntime {
        listen_addr: format!("127.0.0.1:{port}"),
        password: "pw-123456".into(),
        cipher: cipher.into(),
        mail_domain: "[example.org]".into(),
        public_ip: String::new(),
        enabled: true,
        ws_enabled: true,
        grpc_enabled: true,
        allowed_ports: ["993", "465"]
            .iter()
            .map(|s| s.to_string())
            .collect::<HashSet<_>>(),
        tls_cert_path: cert.to_path_buf(),
        tls_key_path: key.to_path_buf(),
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn wait_for(path: &std::path::Path) -> String {
    for _ in 0..100 {
        if let Ok(s) = std::fs::read_to_string(path) {
            if !s.is_empty() {
                return s;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} never written", path.display());
}

#[tokio::test]
async fn xray_transports_get_generated_configs() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.path().join("calls");
    std::fs::create_dir_all(&log).unwrap();
    // `xray run -c <config>`: copy the config next to the log and wait.
    let script = format!(
        "#!/bin/sh\nd=$(/usr/bin/dirname \"$3\")\n/bin/cp \"$3\" \"{}/${{d##*/}}.json\"\nexec /bin/sleep 30\n",
        log.display()
    );
    let xray = bin.join("xray");
    std::fs::write(&xray, script).unwrap();
    std::fs::set_permissions(&xray, std::fs::Permissions::from_mode(0o755)).unwrap();

    // No xray on PATH: transports are skipped and the TCP listener still runs.
    std::env::set_var("PATH", dir.path().join("empty"));
    let cert = dir.path().join("cert.pem");
    let key = dir.path().join("key.pem");
    let handle = spawn_shadowsocks_server(runtime(free_port(), "aes-128-gcm", &cert, &key))
        .await
        .unwrap();
    handle.shutdown();

    std::env::set_var("PATH", &bin);

    // Without TLS files only the WS transport starts.
    let port = free_port();
    let handle = spawn_shadowsocks_server(runtime(port, "aes_256_gcm", &cert, &key))
        .await
        .unwrap();
    let pid = std::process::id();
    let ws = wait_for(&log.join(format!("chatmail-xray-ws-{pid}.json"))).await;
    let ws: serde_json::Value = serde_json::from_str(&ws).unwrap();
    assert_eq!(ws["inbounds"][0]["port"], port + 2);
    assert_eq!(ws["inbounds"][0]["settings"]["method"], "aes-256-gcm");
    assert_eq!(ws["inbounds"][0]["streamSettings"]["network"], "ws");
    assert_eq!(ws["routing"]["rules"][0]["port"], "465,993");
    assert!(!log.join(format!("chatmail-xray-grpc-{pid}.json")).exists());
    handle.shutdown();

    // With TLS files, gRPC starts too and names the mail domain.
    std::fs::write(&cert, "cert").unwrap();
    std::fs::write(&key, "key").unwrap();
    let port = free_port();
    let handle = spawn_shadowsocks_server(runtime(port, "chacha20-ietf-poly1305", &cert, &key))
        .await
        .unwrap();
    let grpc = wait_for(&log.join(format!("chatmail-xray-grpc-{pid}.json"))).await;
    let grpc: serde_json::Value = serde_json::from_str(&grpc).unwrap();
    assert_eq!(grpc["inbounds"][0]["port"], port + 1);
    let stream = &grpc["inbounds"][0]["streamSettings"];
    assert_eq!(stream["network"], "grpc");
    assert_eq!(stream["tlsSettings"]["serverName"], "example.org");
    assert_eq!(
        stream["tlsSettings"]["certificates"][0]["certificateFile"],
        cert.display().to_string()
    );
    handle.shutdown();

    // A public IP wins as the TLS server name.
    let mut rt = runtime(free_port(), "aes-128-gcm", &cert, &key);
    rt.public_ip = "203.0.113.4".into();
    std::fs::remove_file(log.join(format!("chatmail-xray-grpc-{pid}.json"))).unwrap();
    let handle = spawn_shadowsocks_server(rt).await.unwrap();
    let grpc = wait_for(&log.join(format!("chatmail-xray-grpc-{pid}.json"))).await;
    assert!(grpc.contains("203.0.113.4"), "{grpc}");
    handle.shutdown();
}
