// Copyright (C) 2026 themadorg
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! End-to-end and storage-level big-group messaging benchmark suite for Madmail.
//!
//! Runs against a real filesystem (`target/bench-tmp` on the workspace volume, NOT tmpfs)
//! with real SQLite databases, real TCP SMTP/IMAP/HTTP listeners, real RFC 3156 PGP/MIME
//! payloads, and real concurrent IMAP IDLE -> FETCH BODY.PEEK[] -> STORE \Deleted clients.
//!
//! Run with:
//!     cargo bench -p chatmail-integration --bench big_group_bench
//! Or filter a single scenario:
//!     cargo bench -p chatmail-integration --bench big_group_bench -- local_group_200

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use base64::Engine;
use chatmail_auth::hash_password;
use chatmail_config::{AppConfig, CredentialPolicy};
use chatmail_db::DbPool;
use chatmail_delivery::{start_outbound_queue, DeliveryContext};
use chatmail_fed::mxdeliv::FedState;
use chatmail_fed::server::federation_router;
use chatmail_imap::{run_imap_listener, ImapSessionConfig};
use chatmail_smtp::{run_smtp_listener, SmtpSessionConfig};
use chatmail_state::AppState;
use chatmail_storage::{
    delete_known_messages, deliver_local_messages, list_mailbox_messages, open_blob_for_stream,
    BlobSource,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;
use tokio_util::sync::CancellationToken;

const DOMAIN: &str = "bench.test";
const PEER_DOMAIN: &str = "peer.test";
const PASS: &str = "bench-secret-pw";

fn bench_tempdir() -> tempfile::TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("target")
        .join("bench-tmp");
    std::fs::create_dir_all(&base).expect("create target/bench-tmp");
    tempfile::tempdir_in(&base).expect("tempdir in target/bench-tmp")
}

/// Build a valid RFC 3156 PGP/MIME group message of approximately `target_bytes`.
fn build_group_pgp_message(
    from: &str,
    group_size: usize,
    seq: usize,
    target_bytes: usize,
) -> Vec<u8> {
    let boundary = format!("dc-group-bnd-{seq}");
    let mut header = format!(
        "From: <{from}>\r\n\
To: group-{group_size}@{DOMAIN}\r\n\
Date: Sat, 19 Dec 2026 20:00:00 +0000\r\n\
Message-ID: <bench-msg-{seq}-k{group_size}@{DOMAIN}>\r\n\
Subject: [...]\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"{boundary}\"\r\n\
\r\n\
--{boundary}\r\n\
Content-Type: application/pgp-encrypted\r\n\
\r\n\
Version: 1\r\n\
\r\n\
--{boundary}\r\n\
Content-Type: application/octet-stream\r\n\
\r\n\
-----BEGIN PGP MESSAGE-----\r\n\r\n"
    )
    .into_bytes();

    let trailer = format!("\r\n-----END PGP MESSAGE-----\r\n--{boundary}--\r\n").into_bytes();
    let payload_budget = target_bytes.saturating_sub(header.len() + trailer.len());
    let line = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/ABCDEFGHIJKL\r\n";
    let mut body = Vec::with_capacity(header.len() + payload_budget + trailer.len() + 128);
    body.append(&mut header);
    let mut written = 0usize;
    while written < payload_budget {
        let take = (payload_budget - written).min(line.len());
        if take < line.len() {
            body.extend_from_slice(&line[..take.saturating_sub(2)]);
            body.extend_from_slice(b"\r\n");
            break;
        }
        body.extend_from_slice(line);
        written += line.len();
    }
    body.extend_from_slice(&trailer);
    body
}

struct BenchServer {
    smtp_addr: SocketAddr,
    imap_addr: SocketAddr,
    pool: DbPool,
    ctx: Arc<AppState>,
    cancel: CancellationToken,
}

async fn start_bench_server(
    dir: &Path,
    domain: &str,
    push_enabled: bool,
    users: &[String],
) -> BenchServer {
    let db_path = dir.join("chatmail.db");
    let pool = chatmail_db::init_db(&db_path).await.expect("init_db");

    if push_enabled {
        chatmail_push::set_push_mode(&pool, chatmail_push::PushMode::On)
            .await
            .expect("push on");
    } else {
        chatmail_push::set_push_mode(&pool, chatmail_push::PushMode::Off)
            .await
            .expect("push off");
    }

    let cfg = AppConfig {
        hostname: Some(domain.to_string()),
        primary_domain: Some(domain.to_string()),
        ..Default::default()
    };
    let ctx = Arc::new(AppState::with_quota_and_message_limit(
        dir,
        chatmail_config::DEFAULT_QUOTA_BYTES,
        &cfg,
        pool.clone(),
    ));

    let pw_hash = hash_password(PASS).expect("hash password");
    for user in users {
        chatmail_db::passwords::create_user(&pool, user, &pw_hash)
            .await
            .expect("create user");
        ctx.mailbox_store
            .init_user_dir(user)
            .await
            .expect("init dir");
    }
    ctx.hydrate(&pool, &cfg).await.expect("hydrate");
    for user in users {
        ctx.auth.mark_login_settled(user.clone());
    }

    let cancel = CancellationToken::new();

    // Reserve ephemeral ports via std listener then hand off to production listeners.
    let smtp_probe = std::net::TcpListener::bind("127.0.0.1:0").expect("probe smtp");
    let smtp_addr = smtp_probe.local_addr().unwrap();
    drop(smtp_probe);

    let imap_probe = std::net::TcpListener::bind("127.0.0.1:0").expect("probe imap");
    let imap_addr = imap_probe.local_addr().unwrap();
    drop(imap_probe);

    let local_domains = cfg.effective_local_domains(domain);
    let smtp_cfg = SmtpSessionConfig {
        hostname: format!("mx.{domain}"),
        primary_domain: domain.to_string(),
        local_domains,
        jit_domain: None,
        credential_policy: CredentialPolicy::default(),
        require_auth: true,
        module: "submission",
        starttls_config: None,
    };
    let imap_cfg = ImapSessionConfig {
        hostname: format!("imap.{domain}"),
        primary_domain: domain.to_string(),
        jit_domain: None,
        credential_policy: CredentialPolicy::default(),
        turn: None,
        iroh: None,
        push_enabled,
        starttls_config: None,
    };

    let c1 = cancel.clone();
    let ctx1 = Arc::clone(&ctx);
    let pool1 = pool.clone();
    let addr1 = smtp_addr.to_string();
    tokio::spawn(async move {
        let _ = run_smtp_listener(&addr1, c1, None, None, ctx1, pool1, smtp_cfg).await;
    });

    let c2 = cancel.clone();
    let ctx2 = Arc::clone(&ctx);
    let pool2 = pool.clone();
    let addr2 = imap_addr.to_string();
    tokio::spawn(async move {
        if let Err(e) = run_imap_listener(&addr2, c2, None, None, ctx2, pool2, imap_cfg).await {
            eprintln!("[bench] run_imap_listener exited with error: {e}");
        }
    });

    // Wait until both listeners accept TCP connections.
    for addr in [smtp_addr, imap_addr] {
        for _ in 0..100 {
            if TcpStream::connect(addr).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    BenchServer {
        smtp_addr,
        imap_addr,
        pool,
        ctx,
        cancel,
    }
}

/// Pipelined SMTP client reusing a single authenticated TCP connection.
struct SmtpBenchClient {
    reader: BufReader<tokio::io::ReadHalf<TcpStream>>,
    writer: BufWriter<tokio::io::WriteHalf<TcpStream>>,
}

impl SmtpBenchClient {
    async fn connect_and_auth(addr: SocketAddr, user: &str, pass: &str) -> Self {
        let stream = TcpStream::connect(addr).await.expect("smtp connect");
        stream.set_nodelay(true).expect("nodelay");
        let (r, w) = tokio::io::split(stream);
        let mut client = Self {
            reader: BufReader::with_capacity(64 * 1024, r),
            writer: BufWriter::with_capacity(64 * 1024, w),
        };
        let banner = client.read_reply().await;
        assert!(banner.starts_with("220"), "bad smtp banner: {banner}");

        client.send_line("EHLO bench.local\r\n").await;
        let ehlo = client.read_reply().await;
        assert!(ehlo.contains("250 OK"), "bad ehlo: {ehlo}");

        let auth_raw = format!("\0{user}\0{pass}");
        let auth_b64 = base64::engine::general_purpose::STANDARD.encode(auth_raw);
        client
            .send_line(&format!("AUTH PLAIN {auth_b64}\r\n"))
            .await;
        let auth_resp = client.read_reply().await;
        assert!(auth_resp.starts_with("235"), "bad auth: {auth_resp}");
        client
    }

    async fn send_line(&mut self, s: &str) {
        self.writer.write_all(s.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn read_reply(&mut self) -> String {
        let mut out = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            let n = self.reader.read_line(&mut line).await.expect("smtp read");
            assert!(n > 0, "unexpected smtp EOF");
            out.push_str(&line);
            let bytes = line.as_bytes();
            if bytes.len() >= 4 && bytes[3] == b' ' {
                break;
            }
        }
        out
    }

    /// Submit one message to all `rcpts` using RFC 2920 pipelining (MAIL + K*RCPT + DATA).
    async fn send_group_message(
        &mut self,
        mail_from: &str,
        rcpts: &[String],
        body: &[u8],
    ) -> Duration {
        let start = Instant::now();
        let mut cmd_buf = String::with_capacity(64 + rcpts.len() * 48);
        cmd_buf.push_str(&format!("MAIL FROM:<{mail_from}> SIZE={}\r\n", body.len()));
        for r in rcpts {
            cmd_buf.push_str(&format!("RCPT TO:<{r}>\r\n"));
        }
        cmd_buf.push_str("DATA\r\n");
        self.writer.write_all(cmd_buf.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();

        // Read MAIL reply + K RCPT replies + DATA 354 reply.
        let r = self.read_reply().await;
        assert!(r.starts_with("250"), "MAIL failed: {r}");
        for _ in rcpts {
            let r = self.read_reply().await;
            assert!(r.starts_with("250"), "RCPT failed: {r}");
        }
        let r = self.read_reply().await;
        assert!(r.starts_with("354"), "DATA failed: {r}");

        // Body lines in our test generator never start with '.', so no dot-stuffing needed.
        self.writer.write_all(body).await.unwrap();
        self.writer.write_all(b".\r\n").await.unwrap();
        self.writer.flush().await.unwrap();

        let done = self.read_reply().await;
        assert!(done.starts_with("250"), "DATA end failed: {done}");
        start.elapsed()
    }
}

type ImapProgress = (
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
);

/// Real Delta Chat-style IMAP receiver: LOGIN -> SELECT INBOX -> IDLE loop
/// (on `* N EXISTS`: DONE -> UID FETCH last_uid+1:* BODY.PEEK[] -> UID STORE +FLAGS.SILENT (\Deleted) -> IDLE).
async fn run_imap_receiver(
    addr: SocketAddr,
    user: String,
    expected_new_msgs: usize,
    ready: Arc<Barrier>,
    total_fetched_bytes: Arc<AtomicUsize>,
    connect_sem: Option<Arc<tokio::sync::Semaphore>>,
    progress: Option<ImapProgress>,
) -> Vec<Instant> {
    let connect_permit = match &connect_sem {
        Some(sem) => Some(sem.acquire().await.expect("connect sem")),
        None => None,
    };
    let stream = TcpStream::connect(addr).await.expect("imap connect");
    stream.set_nodelay(true).expect("nodelay");
    if let Some((c, _, _, _)) = &progress {
        c.fetch_add(1, Ordering::Relaxed);
    }
    let (r, w) = tokio::io::split(stream);
    let mut reader = BufReader::with_capacity(64 * 1024, r);
    let mut writer = BufWriter::with_capacity(16 * 1024, w);
    let mut line = String::new();
    let mut tag_num = 1u32;

    // Greeting
    let g_res = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line)).await;
    drop(connect_permit);
    match g_res {
        Ok(Ok(n)) if n > 0 => {}
        other => {
            eprintln!("[bench] {user} greeting failed/timeout: {other:?}");
            panic!("greeting failed for {user}: {other:?}");
        }
    }
    assert!(line.contains("IMAP4rev1 ready"), "bad greeting: {line}");

    // LOGIN
    let t = format!("a{tag_num:04}");
    tag_num += 1;
    writer
        .write_all(format!("{t} LOGIN {user} {PASS}\r\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    match tokio::time::timeout(Duration::from_secs(5), read_until_tagged(&mut reader, &t)).await {
        Ok(_) => {}
        Err(_) => {
            eprintln!("[bench] {user} LOGIN timed out!");
            panic!("LOGIN timed out for {user}");
        }
    }
    if let Some((_, c, _, _)) = &progress {
        c.fetch_add(1, Ordering::Relaxed);
    }

    // SELECT INBOX — record initial UIDNEXT so we only fetch newly arriving messages.
    let t = format!("a{tag_num:04}");
    tag_num += 1;
    writer
        .write_all(format!("{t} SELECT INBOX\r\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let sel_resp = read_until_tagged(&mut reader, &t).await;
    if let Some((_, _, c, _)) = &progress {
        c.fetch_add(1, Ordering::Relaxed);
    }
    let initial_uid_next = parse_uidnext(&sel_resp).unwrap_or(1);
    let mut last_uid = initial_uid_next.saturating_sub(1);

    // Enter initial IDLE BEFORE signaling barrier so all K receivers are live in IDLE!
    let mut idle_tag = format!("a{tag_num:04}");
    tag_num += 1;
    writer
        .write_all(format!("{idle_tag} IDLE\r\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("+ "), "IDLE continuation expected: {line}");
    if let Some((_, _, _, c)) = &progress {
        c.fetch_add(1, Ordering::Relaxed);
    }

    ready.wait().await;

    let mut received_times = Vec::with_capacity(expected_new_msgs);
    let mut received = 0usize;
    let mut body_scratch = Vec::with_capacity(64 * 1024);

    while received < expected_new_msgs {
        // Wait for `* N EXISTS` during IDLE.
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.expect("idle read");
            assert!(
                n > 0,
                "IMAP EOF in IDLE for {user} after {received}/{expected_new_msgs}"
            );
            if line.contains("EXISTS") {
                // Exit IDLE immediately.
                writer.write_all(b"DONE\r\n").await.unwrap();
                writer.flush().await.unwrap();
                read_until_tagged(&mut reader, &idle_tag).await;
                break;
            }
        }

        // UID FETCH <last_uid+1>:* (UID FLAGS RFC822.SIZE BODY.PEEK[])
        let fetch_start_uid = last_uid + 1;
        let t = format!("a{tag_num:04}");
        tag_num += 1;
        writer
            .write_all(
                format!(
                    "{t} UID FETCH {fetch_start_uid}:* (UID FLAGS RFC822.SIZE BODY.PEEK[])\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        writer.flush().await.unwrap();

        let (raw_uids, bytes_sum) = read_fetch_response(&mut reader, &t, &mut body_scratch).await;
        total_fetched_bytes.fetch_add(bytes_sum, Ordering::Relaxed);

        // RFC 3501 §6.4.8: `UID FETCH (last+1):*` still returns `last` when the mailbox
        // is non-empty and has no newer messages; real IMAP clients (incl. Delta Chat)
        // filter to `uid > last_uid`.
        let fetched_uids: Vec<u32> = raw_uids.into_iter().filter(|&u| u > last_uid).collect();
        if !fetched_uids.is_empty() {
            let max_uid = *fetched_uids.iter().max().unwrap();
            let min_uid = *fetched_uids.iter().min().unwrap();
            last_uid = last_uid.max(max_uid);

            // Delta Chat marks fetched messages \Deleted immediately (XCHATMAIL).
            let t = format!("a{tag_num:04}");
            tag_num += 1;
            let range = if min_uid == max_uid {
                format!("{min_uid}")
            } else {
                format!("{min_uid}:{max_uid}")
            };
            writer
                .write_all(
                    format!("{t} UID STORE {range} +FLAGS.SILENT (\\Deleted)\r\n").as_bytes(),
                )
                .await
                .unwrap();
            writer.flush().await.unwrap();
            read_until_tagged(&mut reader, &t).await;

            let done_at = Instant::now();
            for _ in 0..fetched_uids.len() {
                received += 1;
                received_times.push(done_at);
            }
        }

        if received < expected_new_msgs {
            idle_tag = format!("a{tag_num:04}");
            tag_num += 1;
            writer
                .write_all(format!("{idle_tag} IDLE\r\n").as_bytes())
                .await
                .unwrap();
            writer.flush().await.unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            assert!(
                line.starts_with("+ "),
                "re-IDLE continuation expected: {line}"
            );
        }
    }

    let t = format!("a{tag_num:04}");
    let _ = writer.write_all(format!("{t} LOGOUT\r\n").as_bytes()).await;
    let _ = writer.flush().await;
    received_times
}

async fn read_until_tagged<R: AsyncBufReadExt + Unpin>(reader: &mut R, tag: &str) -> String {
    let mut acc = String::new();
    let mut line = String::new();
    let prefix = format!("{tag} ");
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await.expect("imap read tagged");
        assert!(n > 0, "unexpected IMAP EOF waiting for {tag}");
        acc.push_str(&line);
        if line.starts_with(&prefix) {
            assert!(line.contains(" OK "), "IMAP command {tag} failed: {line}");
            return acc;
        }
    }
}

async fn read_fetch_response<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    tag: &str,
    scratch: &mut Vec<u8>,
) -> (Vec<u32>, usize) {
    let mut uids = Vec::new();
    let mut bytes_total = 0usize;
    let mut line = String::new();
    let prefix = format!("{tag} ");
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await.expect("fetch read line");
        assert!(n > 0, "unexpected EOF in FETCH waiting for {tag}");
        if line.starts_with(&prefix) {
            assert!(line.contains(" OK "), "FETCH {tag} failed: {line}");
            return (uids, bytes_total);
        }
        if let Some(uid) = parse_uid_from_fetch_line(&line) {
            uids.push(uid);
        }
        if let Some(lit_len) = parse_trailing_literal_len(&line) {
            scratch.resize(lit_len, 0);
            reader
                .read_exact(scratch)
                .await
                .expect("fetch literal body");
            bytes_total += lit_len;
            // Read closing `)\r\n` line after literal.
            line.clear();
            reader
                .read_line(&mut line)
                .await
                .expect("fetch literal close");
        }
    }
}

fn parse_uidnext(resp: &str) -> Option<u32> {
    let idx = resp.find("UIDNEXT ")?;
    resp[idx + 8..]
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn parse_uid_from_fetch_line(line: &str) -> Option<u32> {
    let idx = line.find("UID ")?;
    line[idx + 4..]
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn parse_trailing_literal_len(line: &str) -> Option<usize> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if !trimmed.ends_with('}') {
        return None;
    }
    let open = trimmed.rfind('{')?;
    trimmed[open + 1..trimmed.len() - 1].parse().ok()
}

fn pct(sorted_ms: &[f64], p: f64) -> f64 {
    if sorted_ms.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_ms.len() as f64 - 1.0) * p).round() as usize;
    sorted_ms[idx.min(sorted_ms.len() - 1)]
}

#[cfg(unix)]
fn cpu_time_ms() -> (f64, f64) {
    let mut ru = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, ru.as_mut_ptr()) };
    if rc != 0 {
        return (0.0, 0.0);
    }
    let ru = unsafe { ru.assume_init() };
    let user = ru.ru_utime.tv_sec as f64 * 1000.0 + ru.ru_utime.tv_usec as f64 / 1000.0;
    let sys = ru.ru_stime.tv_sec as f64 * 1000.0 + ru.ru_stime.tv_usec as f64 / 1000.0;
    (user, sys)
}

#[cfg(not(unix))]
fn cpu_time_ms() -> (f64, f64) {
    (0.0, 0.0)
}

async fn run_local_group_scenario(
    name: &str,
    group_size: usize,
    senders: usize,
    msgs_per_sender: usize,
    msg_bytes: usize,
    push_enabled: bool,
    backlog_msgs: usize,
) {
    let total_msgs = senders * msgs_per_sender;
    let total_deliveries = total_msgs * group_size;

    let tmp = bench_tempdir();
    let sender_users: Vec<String> = (0..senders)
        .map(|i| format!("sender{i}@{DOMAIN}"))
        .collect();
    let rcpt_users: Vec<String> = (0..group_size)
        .map(|i| format!("member{i:04}@{DOMAIN}"))
        .collect();
    let mut all_users = sender_users.clone();
    all_users.extend(rcpt_users.clone());

    let srv = start_bench_server(tmp.path(), DOMAIN, push_enabled, &all_users).await;

    // Optional pre-existing mailbox backlog (e.g. offline/lagging group members).
    if backlog_msgs > 0 {
        let seed_body = build_group_pgp_message(&sender_users[0], group_size, 999_000, 4 * 1024);
        for b in 0..backlog_msgs {
            let deliveries: Vec<(String, String)> = rcpt_users
                .iter()
                .map(|u| (u.clone(), format!("seed-{b}-{u}")))
                .collect();
            deliver_local_messages(&srv.ctx.mailbox_store, &deliveries, &seed_body)
                .await
                .expect("seed backlog");
        }
        // Settle the pre-existing backlog on disk so the benchmark measures steady-state
        // delivery against an existing backlog rather than leftover seed setup I/O.
        srv.ctx
            .mailbox_store
            .flush_pending()
            .await
            .expect("flush backlog seed");
    }

    // Spawn K real IMAP IDLE clients simultaneously (exercises high-backlog TCP listen).
    let ready = Arc::new(Barrier::new(group_size + 1));
    let total_fetched_bytes = Arc::new(AtomicUsize::new(0));
    let mut rx_handles = Vec::with_capacity(group_size);
    for u in &rcpt_users {
        let addr = srv.imap_addr;
        let user = u.clone();
        let bar = Arc::clone(&ready);
        let bytes_ctr = Arc::clone(&total_fetched_bytes);
        rx_handles.push(tokio::spawn(async move {
            run_imap_receiver(addr, user, total_msgs, bar, bytes_ctr, None, None).await
        }));
    }

    // Connect all senders over real TCP SMTP AUTH before starting timer.
    let mut smtp_clients = Vec::with_capacity(senders);
    for s in &sender_users {
        smtp_clients.push(SmtpBenchClient::connect_and_auth(srv.smtp_addr, s, PASS).await);
    }

    ready.wait().await;
    // Small settle so `+ idling` and initial catch-up are complete.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Pre-build encrypted payloads outside the timer (client-side encryption isn't server work).
    let mut sender_payloads: Vec<Vec<Vec<u8>>> = Vec::with_capacity(senders);
    for (s_idx, sender) in sender_users.iter().enumerate().take(senders) {
        let mut list = Vec::with_capacity(msgs_per_sender);
        for m in 0..msgs_per_sender {
            list.push(build_group_pgp_message(
                sender,
                group_size,
                s_idx * 1000 + m,
                msg_bytes,
            ));
        }
        sender_payloads.push(list);
    }

    let (cpu_u0, cpu_s0) = cpu_time_ms();
    let wall_start = Instant::now();

    let mut tx_handles = Vec::with_capacity(senders);
    for (s_idx, mut client) in smtp_clients.into_iter().enumerate() {
        let from = sender_users[s_idx].clone();
        let rcpts = rcpt_users.clone();
        let payloads = sender_payloads[s_idx].clone();
        tx_handles.push(tokio::spawn(async move {
            let mut lats = Vec::with_capacity(payloads.len());
            for body in &payloads {
                let d = client.send_group_message(&from, &rcpts, body).await;
                lats.push(d.as_secs_f64() * 1000.0);
            }
            lats
        }));
    }

    let mut smtp_lats_ms = Vec::with_capacity(total_msgs);
    for h in tx_handles {
        smtp_lats_ms.extend(h.await.expect("sender join"));
    }
    let smtp_all_done = wall_start.elapsed();

    for h in rx_handles {
        let times = h.await.expect("receiver join");
        assert_eq!(times.len(), total_msgs);
    }
    let wall_total = wall_start.elapsed();
    let (cpu_u1, cpu_s1) = cpu_time_ms();

    srv.cancel.cancel();

    smtp_lats_ms.sort_by(|a, b| a.total_cmp(b));
    let deliveries_per_sec = total_deliveries as f64 / wall_total.as_secs_f64();
    let fetched_mb = total_fetched_bytes.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    let mb_per_sec = fetched_mb / wall_total.as_secs_f64();

    println!(
        "\n=== {name} ===\n\
         config        : K={group_size} recipients, senders={senders}, msgs={total_msgs}, body~{} KiB, push={push_enabled}, backlog={backlog_msgs}\n\
         total_wall    : {:8.1} ms  (SMTP submit phase: {:.1} ms)\n\
         throughput    : {:8.1} deliveries/sec  ({total_deliveries} full SMTP->IDLE->FETCH->DELETE cycles, {:.1} MiB/s IMAP egress)\n\
         smtp_accept   : p50={:.2} ms  p95={:.2} ms  max={:.2} ms\n\
         cpu_time      : user={:.1} ms  sys={:.1} ms  (total={:.1} ms)",
        msg_bytes / 1024,
        wall_total.as_secs_f64() * 1000.0,
        smtp_all_done.as_secs_f64() * 1000.0,
        deliveries_per_sec,
        mb_per_sec,
        pct(&smtp_lats_ms, 0.50),
        pct(&smtp_lats_ms, 0.95),
        pct(&smtp_lats_ms, 1.00),
        cpu_u1 - cpu_u0,
        cpu_s1 - cpu_s0,
        (cpu_u1 - cpu_u0) + (cpu_s1 - cpu_s0),
    );
}

async fn run_federated_group_scenario(group_size: usize, msg_count: usize, msg_bytes: usize) {
    let tmp_a = bench_tempdir();
    let tmp_b = bench_tempdir();

    let sender = format!("sender@{DOMAIN}");
    let rcpt_users: Vec<String> = (0..group_size)
        .map(|i| format!("peer{i:04}@{PEER_DOMAIN}"))
        .collect();

    // Server B: receiver with real Axum /mxdeliv + real IMAP IDLE clients.
    let srv_b = start_bench_server(tmp_b.path(), PEER_DOMAIN, false, &rcpt_users).await;
    let mxdeliv_requests = Arc::new(AtomicUsize::new(0));
    let req_ctr = Arc::clone(&mxdeliv_requests);

    let fed_state = FedState {
        pool: srv_b.pool.clone(),
        app: Arc::clone(&srv_b.ctx),
        primary_domain: PEER_DOMAIN.to_string(),
        local_domains: vec![PEER_DOMAIN.to_string()],
    };
    let fed_router =
        federation_router(fed_state).layer(middleware::from_fn(move |req: Request, next: Next| {
            let ctr = Arc::clone(&req_ctr);
            async move {
                ctr.fetch_add(1, Ordering::Relaxed);
                let resp: Response = next.run(req).await;
                resp
            }
        }));
    let fed_listener = TcpListener::bind("127.0.0.1:0").await.expect("fed bind");
    let fed_addr = fed_listener.local_addr().unwrap();
    let fed_cancel = srv_b.cancel.clone();
    tokio::spawn(async move {
        let _ = axum::serve(fed_listener, fed_router)
            .with_graceful_shutdown(fed_cancel.cancelled_owned())
            .await;
    });

    // Server A: sender with real DKIM + OutboundQueue + endpoint override -> Server B /mxdeliv.
    let srv_a =
        start_bench_server(tmp_a.path(), DOMAIN, false, std::slice::from_ref(&sender)).await;
    chatmail_db::set_endpoint_override(
        &srv_a.pool,
        PEER_DOMAIN,
        &format!("http://{fed_addr}/mxdeliv"),
        "bench",
    )
    .await
    .expect("endpoint override");

    let cfg_a = AppConfig {
        hostname: Some(DOMAIN.to_string()),
        primary_domain: Some(DOMAIN.to_string()),
        ..Default::default()
    };
    let delivery_a = DeliveryContext {
        pool: srv_a.pool.clone(),
        state: Arc::clone(&srv_a.ctx),
        primary_domain: DOMAIN.to_string(),
        local_domains: cfg_a.effective_local_domains(DOMAIN),
        dkim: None, // start_outbound_queue auto-creates a real 2048-bit RSA DKIM signer!
    };
    let queue = start_outbound_queue(delivery_a, tmp_a.path(), &cfg_a.queue)
        .await
        .expect("start outbound queue");

    // Start K real IMAP IDLE clients on Server B.
    let ready = Arc::new(Barrier::new(group_size + 1));
    let total_fetched_bytes = Arc::new(AtomicUsize::new(0));
    let mut rx_handles = Vec::with_capacity(group_size);
    for u in &rcpt_users {
        let addr = srv_b.imap_addr;
        let user = u.clone();
        let bar = Arc::clone(&ready);
        let bytes_ctr = Arc::clone(&total_fetched_bytes);
        rx_handles.push(tokio::spawn(async move {
            run_imap_receiver(addr, user, msg_count, bar, bytes_ctr, None, None).await
        }));
    }

    let mut smtp_a = SmtpBenchClient::connect_and_auth(srv_a.smtp_addr, &sender, PASS).await;
    ready.wait().await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let payloads: Vec<Vec<u8>> = (0..msg_count)
        .map(|m| build_group_pgp_message(&sender, group_size, 50_000 + m, msg_bytes))
        .collect();

    let (cpu_u0, cpu_s0) = cpu_time_ms();
    let wall_start = Instant::now();

    let mut smtp_lats = Vec::with_capacity(msg_count);
    for body in &payloads {
        let d = smtp_a.send_group_message(&sender, &rcpt_users, body).await;
        smtp_lats.push(d.as_secs_f64() * 1000.0);
    }
    let enqueue_elapsed = wall_start.elapsed();

    for h in rx_handles {
        let times = h.await.expect("fed receiver join");
        assert_eq!(times.len(), msg_count);
    }
    let wall_total = wall_start.elapsed();
    let (cpu_u1, cpu_s1) = cpu_time_ms();

    // Wait briefly for queue depth to drain to 0.
    for _ in 0..50 {
        if queue.depth().await.unwrap_or(0) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    srv_a.cancel.cancel();
    srv_b.cancel.cancel();

    let total_deliveries = group_size * msg_count;
    let http_reqs = mxdeliv_requests.load(Ordering::Relaxed);
    smtp_lats.sort_by(|a, b| a.total_cmp(b));

    println!(
        "\n=== federated_group_{group_size}_mxdeliv ===\n\
         config        : K={group_size} remote recipients on {PEER_DOMAIN}, msgs={msg_count}, body~{} KiB, RSA-2048 DKIM=on\n\
         total_wall    : {:8.1} ms  (Server A SMTP+enqueue phase: {:.1} ms)\n\
         throughput    : {:8.1} deliveries/sec  ({total_deliveries} cross-relay deliveries, {http_reqs} HTTP /mxdeliv POSTs)\n\
         smtp_enqueue  : p50={:.2} ms  p95={:.2} ms  max={:.2} ms\n\
         cpu_time      : user={:.1} ms  sys={:.1} ms  (total={:.1} ms)",
        msg_bytes / 1024,
        wall_total.as_secs_f64() * 1000.0,
        enqueue_elapsed.as_secs_f64() * 1000.0,
        total_deliveries as f64 / wall_total.as_secs_f64(),
        pct(&smtp_lats, 0.50),
        pct(&smtp_lats, 0.95),
        pct(&smtp_lats, 1.00),
        cpu_u1 - cpu_u0,
        cpu_s1 - cpu_s0,
        (cpu_u1 - cpu_u0) + (cpu_s1 - cpu_s0),
    );
}

async fn run_storage_micro_1000() {
    let group_size = 1000usize;
    let msg_count = 5usize;
    let tmp = bench_tempdir();
    let store = chatmail_storage::MailboxStore::new(tmp.path());
    let users: Vec<String> = (0..group_size)
        .map(|i| format!("u{i:04}@{DOMAIN}"))
        .collect();
    for u in &users {
        store.init_user_dir(u).await.expect("init");
        // Warm the listing cache (steady-state connected IMAP user).
        let _ = list_mailbox_messages(&store, u, "INBOX")
            .await
            .expect("warm");
    }

    let body = build_group_pgp_message("sender@bench.test", group_size, 1, 32 * 1024);

    let mut deliver_ms = 0.0f64;
    let mut list_ms = 0.0f64;
    let mut fetch_ms = 0.0f64;
    let mut delete_ms = 0.0f64;

    for m in 0..msg_count {
        let deliveries: Vec<(String, String)> = users
            .iter()
            .map(|u| (u.clone(), format!("micro-{m}-{u}")))
            .collect();

        let t0 = Instant::now();
        let outcome = deliver_local_messages(&store, &deliveries, &body)
            .await
            .expect("deliver");
        assert_eq!(outcome.delivered.len(), group_size);
        deliver_ms += t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let mut to_fetch = Vec::with_capacity(group_size);
        for u in &users {
            let listing = list_mailbox_messages(&store, u, "INBOX")
                .await
                .expect("list");
            assert_eq!(listing.messages.len(), 1);
            to_fetch.push((
                u.clone(),
                listing.messages[0].base_id.clone(),
                listing.messages[0].filename.clone(),
            ));
        }
        list_ms += t1.elapsed().as_secs_f64() * 1000.0;

        let t2 = Instant::now();
        let mut cache_hits = 0usize;
        for (u, base_id, filename) in &to_fetch {
            match open_blob_for_stream(&store, u, "INBOX", base_id, filename)
                .await
                .expect("open")
            {
                BlobSource::Cached(b) => {
                    assert_eq!(b.len(), body.len());
                    cache_hits += 1;
                }
                BlobSource::File { len, .. } => {
                    assert_eq!(len as usize, body.len());
                }
            }
        }
        assert_eq!(cache_hits, group_size);
        fetch_ms += t2.elapsed().as_secs_f64() * 1000.0;

        let t3 = Instant::now();
        for (u, base_id, filename) in &to_fetch {
            let deleted =
                delete_known_messages(&store, u, "INBOX", &[(base_id.clone(), filename.clone())])
                    .await
                    .expect("delete");
            assert_eq!(deleted, 1);
        }
        delete_ms += t3.elapsed().as_secs_f64() * 1000.0;
    }

    let total_ms = deliver_ms + list_ms + fetch_ms + delete_ms;
    println!(
        "\n=== storage_fanout_1000_micro ===\n\
         config        : K={group_size}, msgs={msg_count}, body=32 KiB, FsyncMode=Optimized (default), real ext4\n\
         per-msg avg   : total={:.2} ms  (deliver={:.2} ms | list={:.2} ms | fetch={:.2} ms | delete={:.2} ms)\n\
         throughput    : {:.1} full-cycle deliveries/sec",
        total_ms / msg_count as f64,
        deliver_ms / msg_count as f64,
        list_ms / msg_count as f64,
        fetch_ms / msg_count as f64,
        delete_ms / msg_count as f64,
        (group_size * msg_count) as f64 / (total_ms / 1000.0),
    );
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filter: Option<String> = args.iter().find(|a| !a.starts_with('-')).cloned();
    let should_run = |name: &str| match &filter {
        None => true,
        Some(f) => name.contains(f.as_str()),
    };

    println!(
        "Madmail Big-Group Messaging Benchmark (real ext4 disk + SQLite + TCP SMTP/IMAP/HTTP)"
    );
    if let Some(f) = &filter {
        println!("Filter: {f}");
    }

    if should_run("storage_fanout_1000_micro") {
        run_storage_micro_1000().await;
    }
    if should_run("local_group_200_text_burst") {
        run_local_group_scenario(
            "local_group_200_text_burst",
            200,
            1,
            20,
            32 * 1024,
            false,
            0,
        )
        .await;
    }
    if should_run("local_group_200_multisender_storm") {
        run_local_group_scenario(
            "local_group_200_multisender_storm",
            200,
            5,
            10,
            32 * 1024,
            false,
            0,
        )
        .await;
    }
    if should_run("local_group_200_large_320k") {
        run_local_group_scenario(
            "local_group_200_large_320k",
            200,
            1,
            5,
            320 * 1024,
            false,
            0,
        )
        .await;
    }
    if should_run("local_group_500_backlog") {
        run_local_group_scenario("local_group_500_backlog", 500, 1, 10, 32 * 1024, false, 100)
            .await;
    }
    if should_run("local_group_200_with_push_enabled") {
        run_local_group_scenario(
            "local_group_200_with_push_enabled",
            200,
            1,
            20,
            32 * 1024,
            true,
            0,
        )
        .await;
    }
    if should_run("federated_group_200_mxdeliv") {
        run_federated_group_scenario(200, 5, 32 * 1024).await;
    }
}
