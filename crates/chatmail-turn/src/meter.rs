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

//! Counts the bytes the TURN server moves over the network.
//!
//! The `turn` crate's own metric covers one direction and is only reported when an
//! allocation ends, so the sockets are wrapped instead.

use std::any::Any;
use std::collections::BTreeSet;
use std::fmt::Debug;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use turn::relay::relay_range::RelayAddressGeneratorRanges;
use turn::relay::RelayAddressGenerator;
use webrtc_util::Conn;

/// Receives the size of every UDP payload, as seen from the server.
pub trait TurnMeter: Debug + Send + Sync {
    fn received(&self, bytes: usize);
    fn sent(&self, bytes: usize);
}

/// Addresses whose packets never leave this machine.
///
/// When both sides of a call use this relay, media passes between two relay sockets here.
pub(crate) type LocalIps = Arc<BTreeSet<IpAddr>>;

/// Wrap `conn` so that its traffic is reported to `meter`, except with peers in `local`.
pub(crate) fn metered(
    conn: Arc<dyn Conn + Send + Sync>,
    meter: Option<&Arc<dyn TurnMeter>>,
    local: LocalIps,
) -> Arc<dyn Conn + Send + Sync> {
    match meter {
        Some(meter) => Arc::new(MeteredConn {
            inner: conn,
            meter: Arc::clone(meter),
            local,
        }),
        None => conn,
    }
}

struct MeteredConn {
    inner: Arc<dyn Conn + Send + Sync>,
    meter: Arc<dyn TurnMeter>,
    local: LocalIps,
}

impl MeteredConn {
    fn count(&self, peer: Option<SocketAddr>, count: impl FnOnce(&dyn TurnMeter)) {
        if !peer.is_some_and(|p| self.local.contains(&p.ip())) {
            count(self.meter.as_ref());
        }
    }
}

type ConnResult<T> = std::result::Result<T, webrtc_util::Error>;

#[async_trait]
impl Conn for MeteredConn {
    async fn connect(&self, addr: SocketAddr) -> ConnResult<()> {
        self.inner.connect(addr).await
    }

    async fn recv(&self, buf: &mut [u8]) -> ConnResult<usize> {
        let n = self.inner.recv(buf).await?;
        self.count(self.inner.remote_addr(), |m| m.received(n));
        Ok(n)
    }

    async fn recv_from(&self, buf: &mut [u8]) -> ConnResult<(usize, SocketAddr)> {
        let (n, from) = self.inner.recv_from(buf).await?;
        self.count(Some(from), |m| m.received(n));
        Ok((n, from))
    }

    async fn send(&self, buf: &[u8]) -> ConnResult<usize> {
        let n = self.inner.send(buf).await?;
        self.count(self.inner.remote_addr(), |m| m.sent(n));
        Ok(n)
    }

    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> ConnResult<usize> {
        let n = self.inner.send_to(buf, target).await?;
        self.count(Some(target), |m| m.sent(n));
        Ok(n)
    }

    fn local_addr(&self) -> ConnResult<SocketAddr> {
        self.inner.local_addr()
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        self.inner.remote_addr()
    }

    async fn close(&self) -> ConnResult<()> {
        self.inner.close().await
    }

    fn as_any(&self) -> &(dyn Any + Send + Sync) {
        self.inner.as_any()
    }
}

/// Hands out relay sockets that report their traffic.
pub(crate) struct MeteredRelays {
    pub inner: RelayAddressGeneratorRanges,
    pub meter: Option<Arc<dyn TurnMeter>>,
    pub local: LocalIps,
}

#[async_trait]
impl RelayAddressGenerator for MeteredRelays {
    fn validate(&self) -> std::result::Result<(), turn::Error> {
        self.inner.validate()
    }

    async fn allocate_conn(
        &self,
        use_ipv4: bool,
        requested_port: u16,
    ) -> std::result::Result<(Arc<dyn Conn + Send + Sync>, SocketAddr), turn::Error> {
        let (conn, addr) = self.inner.allocate_conn(use_ipv4, requested_port).await?;
        Ok((
            metered(conn, self.meter.as_ref(), Arc::clone(&self.local)),
            addr,
        ))
    }
}
