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

//! The meter sees each byte once per network crossing, in both directions.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

use chatmail_turn::{spawn_turn_server_with_opts, TurnClient, TurnMeter, TurnSpawnOpts};

const PACKETS: usize = 50;
const SIZE: usize = 1000;
const PAYLOAD: usize = PACKETS * SIZE;

#[derive(Debug, Default)]
struct Totals {
    received: AtomicUsize,
    sent: AtomicUsize,
}

impl Totals {
    fn take(&self) -> (usize, usize) {
        (self.received.swap(0, SeqCst), self.sent.swap(0, SeqCst))
    }
}

impl TurnMeter for Totals {
    fn received(&self, bytes: usize) {
        self.received.fetch_add(bytes, SeqCst);
    }

    fn sent(&self, bytes: usize) {
        self.sent.fetch_add(bytes, SeqCst);
    }
}

async fn start() -> (chatmail_turn::TurnServerHandle, SocketAddr, Arc<Totals>) {
    let listen = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let totals = Arc::new(Totals::default());
    let opts = TurnSpawnOpts {
        meter: Some(totals.clone()),
        ..TurnSpawnOpts::for_tests()
    };
    let server = spawn_turn_server_with_opts("secret", "test", listen, listen, opts)
        .await
        .unwrap();
    (server, listen, totals)
}

async fn client(server: SocketAddr) -> (TurnClient, SocketAddr) {
    let expiry = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let mut client = TurnClient::new(server, "secret", "test", expiry.to_string())
        .await
        .unwrap();
    let relay = client.allocate().await.unwrap();
    (client, relay)
}

/// Payload plus TURN framing and control messages, but not a second copy.
fn assert_near(got: usize, payload: usize, what: &str) {
    assert!(
        got >= payload && got < payload + payload / 5,
        "{what}: {got} bytes for a payload of {payload}"
    );
}

#[tokio::test]
async fn call_between_two_clients_of_this_relay_is_counted_once() {
    let (_server, listen, totals) = start().await;
    let (alice, relay_a) = client(listen).await;
    let (bob, relay_b) = client(listen).await;
    alice.create_permission(relay_b).await.unwrap();
    bob.create_permission(relay_a).await.unwrap();
    while bob.recv_data(Duration::from_millis(100)).await.is_ok() {}
    totals.take();

    for _ in 0..PACKETS {
        alice.send(relay_b, &[7; SIZE]).await.unwrap();
        let (_, data) = bob.recv_data(Duration::from_secs(3)).await.unwrap();
        assert_eq!(data.len(), SIZE);
    }
    let (received, sent) = totals.take();
    assert_near(received, PAYLOAD, "received from alice");
    assert_near(sent, PAYLOAD, "sent to bob");
}

/// 127.0.0.2 stands in for a peer elsewhere; only Linux answers on it without setup.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn call_with_an_outside_peer_counts_both_sides_of_the_relay() {
    let (_server, listen, totals) = start().await;
    let (alice, relay) = client(listen).await;
    let peer = tokio::net::UdpSocket::bind("127.0.0.2:0").await.unwrap();
    let peer_addr = peer.local_addr().unwrap();
    alice.create_permission(peer_addr).await.unwrap();
    let mut buf = [0; 2048];
    peer.recv_from(&mut buf).await.unwrap();
    totals.take();

    for _ in 0..PACKETS {
        alice.send(peer_addr, &[7; SIZE]).await.unwrap();
        let (n, from) = tokio::time::timeout(Duration::from_secs(3), peer.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((n, from.port()), (SIZE, relay.port()));
    }
    let (received, sent) = totals.take();
    assert_near(received, PAYLOAD, "received from alice");
    assert_near(sent, PAYLOAD, "sent to the peer");

    for _ in 0..PACKETS {
        peer.send_to(&[8; SIZE], relay).await.unwrap();
        alice.recv_data(Duration::from_secs(3)).await.unwrap();
    }
    let (received, sent) = totals.take();
    assert_near(received, PAYLOAD, "received from the peer");
    assert_near(sent, PAYLOAD, "sent to alice");
}
