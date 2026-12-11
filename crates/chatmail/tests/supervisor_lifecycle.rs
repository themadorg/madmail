//! Server supervisor lifecycle: boot, reload, bind failures, and daemon shutdown.
//!
//! In-process tests drive `start_servers` with loopback listeners. The daemon
//! tests run the real `madmail` binary and stop it with SIGTERM.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chatmail::boot::initialize_state;
use chatmail::servers::start_servers;
use chatmail::supervisor::ServerSupervisor;
use chatmail_config::AppConfig;
use chatmail_db::{set_setting, settings_keys, DbPool};
use chatmail_state::{AppState, ReloadRequest, ReloadScope};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

const WAIT: Duration = Duration::from_secs(15);

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn local(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[derive(Clone, Copy)]
struct Ports {
    smtp: u16,
    submission: u16,
    imap: u16,
    http: u16,
    metrics: u16,
}

impl Ports {
    fn fresh() -> Self {
        Self {
            smtp: free_port(),
            submission: free_port(),
            imap: free_port(),
            http: free_port(),
            metrics: free_port(),
        }
    }
}

fn loopback_config(ports: Ports) -> AppConfig {
    AppConfig {
        hostname: Some("127.0.0.1".into()),
        smtp_listen: Some(format!("127.0.0.1:{}", ports.smtp)),
        submission_listen: Some(format!("127.0.0.1:{}", ports.submission)),
        imap_listen: Some(format!("127.0.0.1:{}", ports.imap)),
        http_listen: Some(format!("127.0.0.1:{}", ports.http)),
        openmetrics_listen: Some(format!("127.0.0.1:{}", ports.metrics)),
        ..AppConfig::default()
    }
}

struct Running {
    _supervisor: ServerSupervisor,
    reload: mpsc::Sender<ReloadRequest>,
    pool: DbPool,
    _dir: TempDir,
}

async fn boot(cfg: &AppConfig) -> chatmail_types::Result<Running> {
    let dir = tempfile::tempdir().unwrap();
    let (artifacts, pool) = initialize_state(dir.path(), cfg).await?;
    let app = Arc::new(AppState::with_quota_and_message_limit(
        dir.path(),
        chatmail_config::DEFAULT_QUOTA_BYTES,
        cfg,
        pool.clone(),
    ));
    app.hydrate(&pool, cfg).await?;
    let (supervisor, reload) =
        start_servers(pool.clone(), app, cfg, dir.path(), &artifacts.admin_token).await?;
    assert!(
        supervisor.reload_sender().same_channel(&reload),
        "reload_sender hands out the start channel"
    );
    Ok(Running {
        _supervisor: supervisor,
        reload,
        pool,
        _dir: dir,
    })
}

async fn reload(
    tx: &mpsc::Sender<ReloadRequest>,
    scope: ReloadScope,
) -> chatmail_types::Result<()> {
    let (done, rx) = oneshot::channel();
    tx.send(ReloadRequest {
        scope,
        done: Some(done),
    })
    .await
    .expect("supervisor reload task alive");
    tokio::time::timeout(WAIT, rx)
        .await
        .expect("reload finished in time")
        .expect("reload result sent")
}

/// Read from `port` until `needle` appears, after optionally sending `request`.
async fn exchange(port: u16, request: Option<&[u8]>, needle: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok(mut stream) = TcpStream::connect(local(port)).await {
            if let Some(request) = request {
                stream.write_all(request).await.unwrap();
            }
            let mut seen = Vec::new();
            let mut buf = [0u8; 4096];
            let read_until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < read_until {
                match tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf)).await
                {
                    Ok(Ok(0)) | Ok(Err(_)) => break,
                    Ok(Ok(n)) => {
                        seen.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&seen);
                        if text.contains(needle) {
                            return text.into_owned();
                        }
                    }
                    Err(_) => {}
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "port {port} never answered with {needle:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn smtp_greets(port: u16) {
    exchange(port, None, "220 ").await;
}

async fn imap_greets(port: u16) {
    exchange(port, None, "* OK").await;
}

async fn http_status(port: u16, path: &str) -> String {
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    let response = exchange(port, Some(request.as_bytes()), "\r\n").await;
    response.lines().next().unwrap_or_default().to_string()
}

/// Wait until nothing accepts connections on `port`.
async fn closed(port: u16) {
    let deadline = Instant::now() + WAIT;
    while TcpStream::connect(local(port)).await.is_ok() {
        assert!(Instant::now() < deadline, "port {port} is still open");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_binds_every_configured_loopback_listener() {
    let ports = Ports::fresh();
    let _running = boot(&loopback_config(ports)).await.expect("boot");

    smtp_greets(ports.smtp).await;
    smtp_greets(ports.submission).await;
    imap_greets(ports.imap).await;
    let status = http_status(ports.http, "/").await;
    assert!(status.starts_with("HTTP/1.1 "), "{status}");
    let metrics = http_status(ports.metrics, "/metrics").await;
    assert_eq!(metrics, "HTTP/1.1 200 OK");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_reload_rebinds_listeners_on_new_database_ports() {
    let ports = Ports::fresh();
    let running = boot(&loopback_config(ports)).await.expect("boot");
    smtp_greets(ports.smtp).await;

    // Unchanged settings: every listener comes back on the same port.
    reload(&running.reload, ReloadScope::Full).await.unwrap();
    smtp_greets(ports.smtp).await;
    imap_greets(ports.imap).await;
    assert_eq!(
        http_status(ports.metrics, "/metrics").await,
        "HTTP/1.1 200 OK"
    );

    // Admin port overrides take effect on reload and free the old ports.
    let smtp = free_port();
    let imap = free_port();
    set_setting(&running.pool, settings_keys::SMTP_PORT, &smtp.to_string())
        .await
        .unwrap();
    set_setting(&running.pool, settings_keys::IMAP_PORT, &imap.to_string())
        .await
        .unwrap();
    reload(&running.reload, ReloadScope::Full).await.unwrap();
    smtp_greets(smtp).await;
    imap_greets(imap).await;
    closed(ports.smtp).await;
    closed(ports.imap).await;
    smtp_greets(ports.submission).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_route_reload_moves_only_the_http_listener() {
    let ports = Ports::fresh();
    let running = boot(&loopback_config(ports)).await.expect("boot");
    http_status(ports.http, "/").await;

    let http = free_port();
    set_setting(&running.pool, settings_keys::HTTP_PORT, &http.to_string())
        .await
        .unwrap();
    reload(&running.reload, ReloadScope::HttpRoutes)
        .await
        .unwrap();
    let status = http_status(http, "/").await;
    assert!(status.starts_with("HTTP/1.1 "), "{status}");
    closed(ports.http).await;
    // Mail listeners are not restarted by an HTTP-only reload.
    smtp_greets(ports.smtp).await;
    imap_greets(ports.imap).await;

    // Turning plain HTTP off removes the listener on the next HTTP reload.
    set_setting(&running.pool, settings_keys::HTTP_ENABLED, "false")
        .await
        .unwrap();
    reload(&running.reload, ReloadScope::HttpRoutes)
        .await
        .unwrap();
    closed(http).await;
    smtp_greets(ports.smtp).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_fails_when_a_listen_address_is_taken() {
    for taken in ["smtp", "imap", "http", "metrics"] {
        let ports = Ports::fresh();
        let port = match taken {
            "smtp" => ports.smtp,
            "imap" => ports.imap,
            "http" => ports.http,
            _ => ports.metrics,
        };
        let _holder = std::net::TcpListener::bind(local(port)).unwrap();
        let err = boot(&loopback_config(ports))
            .await
            .err()
            .unwrap_or_else(|| panic!("boot succeeded with the {taken} port taken"));
        let text = err.to_string().to_lowercase();
        assert!(
            text.contains("in use") || text.contains("address"),
            "{taken}: {err}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_reload_reports_the_error_and_a_later_reload_recovers() {
    let ports = Ports::fresh();
    let running = boot(&loopback_config(ports)).await.expect("boot");
    smtp_greets(ports.smtp).await;

    let blocked = free_port();
    let holder = std::net::TcpListener::bind(local(blocked)).unwrap();
    set_setting(
        &running.pool,
        settings_keys::SMTP_PORT,
        &blocked.to_string(),
    )
    .await
    .unwrap();
    let err = reload(&running.reload, ReloadScope::Full)
        .await
        .expect_err("reload onto a taken port must fail");
    assert!(!err.to_string().is_empty());

    let smtp = free_port();
    set_setting(&running.pool, settings_keys::SMTP_PORT, &smtp.to_string())
        .await
        .unwrap();
    reload(&running.reload, ReloadScope::Full).await.unwrap();
    smtp_greets(smtp).await;
    imap_greets(ports.imap).await;
    drop(holder);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_reload_with_an_invalid_admin_path_reports_an_error() {
    let ports = Ports::fresh();
    let running = boot(&loopback_config(ports)).await.expect("boot");
    // API and web paths may not overlap; the router rebuild rejects it.
    set_setting(&running.pool, settings_keys::ADMIN_PATH, "/admin/api")
        .await
        .unwrap();
    let err = reload(&running.reload, ReloadScope::HttpRoutes)
        .await
        .expect_err("overlapping admin paths");
    assert!(err.to_string().contains("overlap"), "{err}");
    // The running HTTP listener is left alone.
    let status = http_status(ports.http, "/").await;
    assert!(status.starts_with("HTTP/1.1 "), "{status}");
}

#[cfg(unix)]
mod daemon {
    use std::io::Read;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{free_port, local, Ports};

    fn write_config(dir: &Path, ports: Ports) -> std::path::PathBuf {
        let path = dir.join("madmail.conf");
        std::fs::write(
            &path,
            format!(
                "hostname 127.0.0.1\n\
                 smtp tcp://127.0.0.1:{} {{\n}}\n\
                 imap tcp://127.0.0.1:{} {{\n}}\n\
                 http tcp://127.0.0.1:{} {{\n}}\n",
                ports.smtp, ports.imap, ports.http
            ),
        )
        .unwrap();
        path
    }

    fn spawn(dir: &Path, config: &Path) -> Child {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_madmail"));
        cmd.arg("--state-dir")
            .arg(dir.join("state"))
            .arg("--config")
            .arg(config)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env_remove("RUST_LOG");
        for var in [
            "CHATMAIL_SMTP_ADDR",
            "CHATMAIL_IMAP_ADDR",
            "CHATMAIL_HTTP_ADDR",
        ] {
            cmd.env_remove(var);
        }
        cmd.spawn().expect("spawn madmail")
    }

    fn wait_exit(child: &mut Child, within: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("madmail did not exit within {within:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stderr(child: &mut Child) -> String {
        let mut text = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_string(&mut text);
        }
        text
    }

    fn sigterm(child: &Child) {
        let status = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .expect("run kill");
        assert!(status.success());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn daemon_serves_then_exits_cleanly_on_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let ports = Ports::fresh();
        let config = write_config(dir.path(), ports);
        let mut child = spawn(dir.path(), &config);

        super::smtp_greets(ports.smtp).await;
        super::imap_greets(ports.imap).await;
        let status = super::http_status(ports.http, "/").await;
        assert!(status.starts_with("HTTP/1.1 "), "{status}");
        assert!(child.try_wait().unwrap().is_none(), "daemon still running");

        sigterm(&child);
        let exit = wait_exit(&mut child, Duration::from_secs(20));
        assert!(
            exit.success(),
            "exit {exit:?}, stderr: {}",
            stderr(&mut child)
        );
        // Graceful exit releases every port.
        for port in [ports.smtp, ports.imap, ports.http] {
            std::net::TcpListener::bind(local(port))
                .unwrap_or_else(|e| panic!("port {port} still held: {e}"));
        }
        assert!(dir.path().join("state/admin_token").is_file());
    }

    #[test]
    fn daemon_exits_with_an_error_when_a_port_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let ports = Ports::fresh();
        let _holder = std::net::TcpListener::bind(local(ports.imap)).unwrap();
        let config = write_config(dir.path(), ports);
        let mut child = spawn(dir.path(), &config);

        let exit = wait_exit(&mut child, Duration::from_secs(30));
        assert!(!exit.success(), "madmail started despite a taken port");
        let err = stderr(&mut child);
        assert!(
            err.contains(&format!("cannot listen on 127.0.0.1:{}", ports.imap)),
            "stderr: {err}"
        );
        // Nothing else stays bound after the failed boot.
        for port in [ports.smtp, ports.http, free_port()] {
            std::net::TcpListener::bind(local(port))
                .unwrap_or_else(|e| panic!("port {port} still held: {e}"));
        }
    }
}
