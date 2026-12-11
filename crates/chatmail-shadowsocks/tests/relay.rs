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

//! The raw TCP Shadowsocks listener, driven by a real Shadowsocks client.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::time::Duration;

use chatmail_shadowsocks::{parse_cipher, spawn_shadowsocks_server, ShadowsocksRuntime};
use shadowsocks::config::{ServerAddr, ServerConfig, ServerType};
use shadowsocks::context::Context;
use shadowsocks::relay::socks5::Address;
use shadowsocks::relay::tcprelay::proxy_stream::ProxyClientStream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const PASSWORD: &str = "test-password-123";

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn runtime(listen: &str, cipher: &str, allowed: &[u16]) -> ShadowsocksRuntime {
    ShadowsocksRuntime {
        listen_addr: listen.into(),
        password: PASSWORD.into(),
        cipher: cipher.into(),
        mail_domain: "example.org".into(),
        public_ip: String::new(),
        enabled: true,
        ws_enabled: false,
        grpc_enabled: false,
        allowed_ports: allowed
            .iter()
            .map(|p| p.to_string())
            .collect::<HashSet<_>>(),
        tls_cert_path: "/nonexistent/cert.pem".into(),
        tls_key_path: "/nonexistent/key.pem".into(),
    }
}

/// Echo server on loopback; returns its port.
async fn echo_server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

async fn round_trip(ss_port: u16, cipher: &str, target: Address) -> std::io::Result<Vec<u8>> {
    let ctx = Context::new_shared(ServerType::Local);
    let svr = ServerConfig::new(
        ServerAddr::SocketAddr(SocketAddr::from(([127, 0, 0, 1], ss_port))),
        PASSWORD,
        parse_cipher(cipher).unwrap(),
    )
    .unwrap();
    let mut stream = ProxyClientStream::connect(ctx, &svr, target).await?;
    stream.write_all(b"ping through ss").await?;
    let mut buf = vec![0u8; 15];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut buf))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "no reply"))??;
    Ok(buf)
}

#[tokio::test]
async fn relays_only_to_allowed_local_ports() {
    let echo = echo_server().await;
    let blocked_echo = echo_server().await;
    for cipher in ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"] {
        let ss_port = free_port();
        let handle =
            spawn_shadowsocks_server(runtime(&format!("127.0.0.1:{ss_port}"), cipher, &[echo]))
                .await
                .unwrap();

        // The target host is ignored: traffic always goes to 127.0.0.1.
        let out = round_trip(
            ss_port,
            cipher,
            Address::DomainNameAddress("anything.example".into(), echo),
        )
        .await
        .unwrap();
        assert_eq!(out, b"ping through ss", "{cipher}");
        let out = round_trip(
            ss_port,
            cipher,
            Address::SocketAddress(SocketAddr::from(([10, 1, 2, 3], echo))),
        )
        .await
        .unwrap();
        assert_eq!(out, b"ping through ss", "{cipher}");

        // A port the server does not use is closed without relaying.
        let blocked = round_trip(
            ss_port,
            cipher,
            Address::SocketAddress(SocketAddr::from(([127, 0, 0, 1], blocked_echo))),
        )
        .await;
        assert!(blocked.is_err(), "{cipher}: blocked port must not relay");

        // While disabled, connections are dropped.
        handle.set_accepting(false);
        let dropped = round_trip(
            ss_port,
            cipher,
            Address::SocketAddress(SocketAddr::from(([127, 0, 0, 1], echo))),
        )
        .await;
        assert!(dropped.is_err(), "{cipher}: disabled listener must drop");
        handle.set_accepting(true);
        round_trip(
            ss_port,
            cipher,
            Address::SocketAddress(SocketAddr::from(([127, 0, 0, 1], echo))),
        )
        .await
        .unwrap();

        handle.shutdown();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", ss_port))
                .await
                .is_err(),
            "{cipher}: listener closed after shutdown"
        );
    }
}

#[tokio::test]
async fn rejects_bad_cipher_address_and_busy_port() {
    let err = spawn_shadowsocks_server(runtime("127.0.0.1:0", "rc4-md5", &[]))
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("unsupported shadowsocks cipher"), "{err}");

    let err = spawn_shadowsocks_server(runtime("not-an-address", "aes-128-gcm", &[]))
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("invalid ss_addr"), "{err}");

    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = busy.local_addr().unwrap().to_string();
    let err = spawn_shadowsocks_server(runtime(&addr, "aes-128-gcm", &[]))
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("shadowsocks listen on"), "{err}");
}
