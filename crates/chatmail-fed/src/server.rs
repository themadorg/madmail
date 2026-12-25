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

use axum::extract::DefaultBodyLimit;
use axum::routing::post;
use axum::Router;
use chatmail_db::DbPool;
use chatmail_state::AppState;
use chatmail_types::Result;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use rustls::ServerConfig;
use tokio::net::{TcpListener, TcpSocket};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::mxdeliv::{mxdeliv_handler, FedState};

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

/// Federation routes plus the admin/www routes, as served on the HTTP(S) port.
///
/// Shared with the ALPN demux so both listeners serve exactly the same surface.
pub fn build_router(
    pool: DbPool,
    app: Arc<AppState>,
    primary_domain: String,
    local_domains: Vec<String>,
    extra: Option<Router>,
) -> Router {
    let mut router = federation_router(FedState {
        pool,
        app,
        primary_domain,
        local_domains,
    });
    if let Some(more) = extra {
        router = router.merge(more);
    }
    router
}

/// Allow up to 512 HTTP/1.1 headers on inbound `/mxdeliv` connections so Madmail v1
/// (Go `net/http`) peers sending 100+ `X-Mail-To` headers in a single POST are accepted
/// instead of rejected by hyper's default 100-header cap.
const HTTP1_MAX_HEADERS: usize = 512;

/// Serve one already-TLS-terminated connection as HTTP.
///
/// Split out of the accept loop so the shared-port ALPN demux can route a
/// connection here after deciding it is not IMAP or submission.
pub async fn serve_tls_conn<S>(tls_stream: S, router: Router, peer: std::net::SocketAddr)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let io = TokioIo::new(tls_stream);
    let hyper_svc =
        TowerToHyperService::new(router.layer(axum::Extension(chatmail_state::SecureHttp)));
    // WebSocket upgrades (WebIMAP /webimap/ws) require the upgrade-aware
    // connection driver; plain serve_connection closes right after 101.
    let mut builder = Builder::new(TokioExecutor::new());
    builder.http1().max_headers(HTTP1_MAX_HEADERS);
    if let Err(e) = builder.serve_connection_with_upgrades(io, hyper_svc).await {
        tracing::debug!(%peer, error = %e, "HTTP connection ended");
    }
}

pub fn federation_router(state: FedState) -> Router {
    // Axum defaults to 2 MiB; federated post-messages exceed that (cap: max_federation_size).
    let max_body = state.app.federation_size.effective().max(1) as usize;
    Router::new()
        .route("/mxdeliv", post(mxdeliv_handler))
        .layer(DefaultBodyLimit::max(max_body))
        .with_state(state)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_http_listener(
    addr: &str,
    cancel: CancellationToken,
    tls: Option<Arc<ServerConfig>>,
    pool: DbPool,
    app: Arc<AppState>,
    primary_domain: String,
    local_domains: Vec<String>,
    extra: Option<Router>,
) -> Result<()> {
    let router = build_router(pool, app, primary_domain, local_domains, extra);

    let listener = bind_tcp_listener(addr).await?;
    let tls_acceptor = tls.map(TlsAcceptor::from);
    info!(%addr, tls = tls_acceptor.is_some(), "HTTP listener (federation + admin)");

    if tls_acceptor.is_none() {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    info!(%addr, "HTTP listener stopped");
                    break;
                }
                accept = listener.accept() => {
                    let (stream, peer) = accept?;
                    let _ = stream.set_nodelay(true);
                    let app = router.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let hyper_svc = TowerToHyperService::new(app);
                        let mut builder = Builder::new(TokioExecutor::new());
                        builder.http1().max_headers(HTTP1_MAX_HEADERS);
                        if let Err(e) = builder
                            .serve_connection_with_upgrades(io, hyper_svc)
                            .await
                        {
                            tracing::debug!(%peer, error = %e, "HTTP connection ended");
                        }
                    });
                }
            }
        }
        return Ok(());
    }

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                info!(%addr, "HTTP listener stopped");
                break;
            }
            accept = listener.accept() => {
                let (stream, peer) = accept?;
                let app = router.clone();
                let acceptor = tls_acceptor.clone().expect("tls branch");
                tokio::spawn(async move {
                    let tls_stream = match acceptor.accept(stream).await {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::debug!(%peer, error = %e, "HTTP TLS handshake failed");
                            return;
                        }
                    };
                    serve_tls_conn(tls_stream, app, peer).await;
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use chatmail_config::AppConfig;
    use chatmail_db::{init_memory_db, seed_install_defaults};
    use chatmail_state::AppState;
    use tower::ServiceExt;

    use super::*;
    use crate::mxdeliv::FedState;

    async fn test_router_with_federation_limit(limit: &str) -> Router {
        let pool = init_memory_db().await.unwrap();
        seed_install_defaults(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let config = AppConfig::default();
        let app = Arc::new(AppState::with_quota_and_message_limit(
            dir.path(),
            chatmail_config::DEFAULT_QUOTA_BYTES,
            &config,
            pool.clone(),
        ));
        app.hydrate(&pool, &config).await.unwrap();
        app.federation_size
            .set_limit(&pool, &config, limit)
            .await
            .unwrap();
        let state = FedState {
            pool,
            app,
            primary_domain: "example.org".into(),
            local_domains: chatmail_types::build_local_domains("example.org", None),
        };
        federation_router(state)
    }

    /// P7-UT04: Axum default body limit is 2 MiB; federation must accept larger POST bodies.
    #[tokio::test]
    async fn p7_ut04_federation_router_accepts_body_above_axum_default() {
        let router = test_router_with_federation_limit("4M").await;
        let body = vec![0u8; 3 * 1024 * 1024];
        let resp = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mxdeliv")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// P7-UT05: bodies over `max_federation_size` are rejected at the HTTP layer (413).
    #[tokio::test]
    async fn p7_ut05_federation_router_rejects_body_over_limit() {
        let router = test_router_with_federation_limit("4M").await;
        let body = vec![0u8; 5 * 1024 * 1024];
        let resp = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mxdeliv")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// Madmail v1 (Go) peers may send >100 `X-Mail-To` headers in one `/mxdeliv` POST;
    /// verify the real TCP HTTP/1.1 listener accepts 120 `X-Mail-To` headers (above hyper's
    /// default 100-header cap).
    #[tokio::test]
    async fn http_listener_accepts_over_100_x_mail_to_headers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let pool = init_memory_db().await.unwrap();
        seed_install_defaults(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let config = AppConfig::default();
        let app = Arc::new(AppState::with_quota_and_message_limit(
            dir.path(),
            chatmail_config::DEFAULT_QUOTA_BYTES,
            &config,
            pool.clone(),
        ));
        app.hydrate(&pool, &config).await.unwrap();
        // Register 120 local users so all 120 headers are delivered.
        for i in 0..120 {
            let addr = format!("m{i}@example.org");
            chatmail_db::passwords::create_user(&pool, &addr, "bcrypt:x")
                .await
                .unwrap();
        }
        app.auth.hydrate(&pool).await.unwrap();

        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);

        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        let app_bg = Arc::clone(&app);
        let pool_bg = pool.clone();
        let srv = tokio::spawn(async move {
            let _ = run_http_listener(
                &addr.to_string(),
                cancel_bg,
                None,
                pool_bg,
                app_bg,
                "example.org".into(),
                chatmail_types::build_local_domains("example.org", None),
                None,
            )
            .await;
        });

        let mut stream = loop {
            match tokio::net::TcpStream::connect(addr).await {
                Ok(s) => break s,
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            }
        };

        let body = concat!(
            "From: <sender@remote.org>\r\n",
            "Subject: big-v1-post\r\n",
            "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"b1\"\r\n",
            "\r\n",
            "--b1\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n",
            "--b1\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\nAA==\r\n-----END PGP MESSAGE-----\r\n",
            "--b1--\r\n"
        );
        let mut req = format!(
            "POST /mxdeliv HTTP/1.1\r\nHost: example.org\r\nConnection: close\r\nContent-Length: {}\r\nX-Mail-From: sender@remote.org\r\n",
            body.len()
        );
        for i in 0..120 {
            req.push_str(&format!("X-Mail-To: m{i}@example.org\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body);

        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp_bytes = Vec::new();
        stream.read_to_end(&mut resp_bytes).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp_bytes);
        assert!(
            resp_str.starts_with("HTTP/1.1 200 OK"),
            "expected 200 OK for 120 X-Mail-To headers, got: {resp_str}"
        );

        let listed = chatmail_storage::list_mailbox_messages(
            &app.mailbox_store,
            "m119@example.org",
            "INBOX",
        )
        .await
        .unwrap();
        assert_eq!(listed.messages.len(), 1);

        cancel.cancel();
        let _ = srv.await;
    }
}
