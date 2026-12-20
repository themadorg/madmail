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

use std::sync::Arc;

use chatmail_db::DbPool;
use chatmail_state::AppState;
use chatmail_types::Result;
use rustls::ServerConfig;
use tokio::net::{TcpListener, TcpSocket};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::session::{SmtpSession, SmtpSessionConfig};

const TCP_LISTEN_BACKLOG: u32 = 4096;

async fn bind_tcp_listener(addr: &str) -> std::io::Result<TcpListener> {
    let mut last_err = None;
    for sa in tokio::net::lookup_host(addr).await? {
        let sock = if sa.is_ipv4() {
            TcpSocket::new_v4()
        } else {
            TcpSocket::new_v6()
        }?;
        #[cfg(not(windows))]
        let _ = sock.set_reuseaddr(true);
        match sock.bind(sa).and_then(|()| sock.listen(TCP_LISTEN_BACKLOG)) {
            Ok(listener) => return Ok(listener),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "could not resolve any address",
        )
    }))
}

pub async fn run_smtp_listener(
    addr: &str,
    cancel: CancellationToken,
    tls: Option<Arc<ServerConfig>>,
    starttls: Option<Arc<ServerConfig>>,
    ctx: Arc<AppState>,
    pool: DbPool,
    mut cfg: SmtpSessionConfig,
) -> Result<()> {
    let listener = bind_tcp_listener(addr).await?;
    let implicit_tls = tls.is_some();
    let tls_acceptor = tls.map(TlsAcceptor::from);
    if !implicit_tls {
        cfg.starttls_config = starttls;
    }
    info!(
        %addr,
        tls = tls_acceptor.is_some(),
        starttls = cfg.starttls_config.is_some(),
        submission = cfg.require_auth,
        "SMTP listening"
    );
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                info!(%addr, "SMTP listener stopped");
                break;
            }
            accept = listener.accept() => {
                let (stream, peer) = accept?;
                // Disable Nagle so small SMTP command replies aren't delayed by 40–200ms.
                if let Err(e) = stream.set_nodelay(true) {
                    tracing::debug!(%peer, error = %e, "SMTP set_nodelay failed");
                }
                let ctx = Arc::clone(&ctx);
                let pool = pool.clone();
                let cfg = cfg.clone();
                let acceptor = tls_acceptor.clone();
                tokio::spawn(async move {
                    let _conn_guard = chatmail_metrics::conn_guard(cfg.module);
                    let mut session = SmtpSession::new(ctx, pool, cfg);
                    let result = if let Some(acceptor) = acceptor {
                        match acceptor.accept(stream).await {
                            Ok(tls_stream) => session.handle_tls_connection(tls_stream).await,
                            Err(e) => {
                                tracing::debug!(%peer, error = %e, "SMTP TLS handshake failed");
                                Ok(())
                            }
                        }
                    } else {
                        session.handle_connection(stream).await
                    };
                    if let Err(e) = result {
                        tracing::debug!(%peer, error = %e, "SMTP session ended");
                    }
                });
            }
        }
    }
    Ok(())
}
