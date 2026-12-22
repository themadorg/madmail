//! The real `madmail` binary on PostgreSQL. Skipped unless `TEST_POSTGRES_DSN`
//! is set to a `postgres://` URL whose role may create databases (CI Test job).
#![cfg(unix)]

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chatmail_config::{DatabaseConfig, DbDriver};
use chatmail_db::{connect_database, db_execute, db_fetch_all, DbPool};
use chatmail_push::{list_device_tokens, upsert_device_token};

const USER: &str = "alice@test.example";

async fn connect(dsn: &str) -> DbPool {
    connect_database(&DatabaseConfig {
        driver: DbDriver::Postgres,
        dsn: dsn.to_string(),
    })
    .await
    .expect("connect to Postgres")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Start madmail, wait for the IMAP greeting, then stop it with SIGTERM.
fn start_and_stop(dir: &Path, dsn: &str) {
    let imap = free_port();
    let config = dir.join("madmail.toml");
    std::fs::write(
        &config,
        format!(
            "hostname = \"127.0.0.1\"\n\
             smtp_listen = \"127.0.0.1:{}\"\n\
             submission_listen = \"127.0.0.1:{}\"\n\
             imap_listen = \"127.0.0.1:{imap}\"\n\
             http_listen = \"127.0.0.1:{}\"\n\
             credentials_driver = \"postgres\"\n\
             credentials_dsn = \"{dsn}\"\n",
            free_port(),
            free_port(),
            free_port()
        ),
    )
    .unwrap();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_madmail"))
            .arg("--state-dir")
            .arg(dir.join("state"))
            .arg("--config")
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env_remove("CHATMAIL_SMTP_ADDR")
            .env_remove("CHATMAIL_IMAP_ADDR")
            .env_remove("CHATMAIL_HTTP_ADDR")
            .spawn()
            .expect("spawn madmail"),
    );

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            let mut err = String::new();
            let _ = server.0.stderr.take().unwrap().read_to_string(&mut err);
            panic!("madmail stopped at startup, {status}: {err}");
        }
        if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", imap)) {
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut greeting = [0u8; 4];
            if stream.read_exact(&mut greeting).is_ok() && &greeting == b"* OK" {
                break;
            }
        }
        assert!(Instant::now() < deadline, "no IMAP greeting");
        std::thread::sleep(Duration::from_millis(50));
    }

    let killed = Command::new("kill")
        .args(["-TERM", &server.0.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let deadline = Instant::now() + Duration::from_secs(20);
    while server.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "madmail did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_starts_and_keeps_push_tokens_on_postgres() {
    let base = match std::env::var("TEST_POSTGRES_DSN") {
        Ok(dsn) if !dsn.trim().is_empty() => dsn,
        _ => {
            eprintln!("skipping live Postgres test (set TEST_POSTGRES_DSN)");
            return;
        }
    };
    let (server, query) = match base.split_once('?') {
        Some((url, query)) => (url, format!("?{query}")),
        None => (base.as_str(), String::new()),
    };
    let name = format!("mm_server_{}", std::process::id());
    let dsn = format!("{}/{name}{query}", server.rsplit_once('/').unwrap().0);
    let admin = connect(&base).await;
    db_execute!(&admin, &format!("CREATE DATABASE {name}")).unwrap();
    // Token ages must not depend on the time zone of the database.
    db_execute!(
        &admin,
        &format!("ALTER DATABASE {name} SET timezone TO 'Asia/Tehran'")
    )
    .unwrap();

    let result = tokio::spawn(async move {
        let dir = tempfile::tempdir().unwrap();
        // A new, empty database.
        start_and_stop(dir.path(), &dsn);

        let pool = connect(&dsn).await;
        db_execute!(
            &pool,
            "INSERT INTO push_tokens (username, device_token, updated_at)
             VALUES (?, 'expired', (now() AT TIME ZONE 'UTC') - INTERVAL '90 days 1 hour'),
                    (?, 'recent', (now() AT TIME ZONE 'UTC') - INTERVAL '89 days 23 hours')",
            USER,
            USER
        )
        .unwrap();
        assert_eq!(list_device_tokens(&pool, USER).await.unwrap(), ["recent"]);

        // Saving twice refreshes the token, and removes the expired one.
        upsert_device_token(&pool, USER, "new").await.unwrap();
        upsert_device_token(&pool, USER, "new").await.unwrap();
        let rows: Vec<(String, bool)> = db_fetch_all!(
            &pool,
            (String, bool),
            "SELECT device_token,
                    updated_at > (now() AT TIME ZONE 'UTC') - INTERVAL '5 minutes'
                    AND updated_at < (now() AT TIME ZONE 'UTC') + INTERVAL '5 minutes'
             FROM push_tokens ORDER BY updated_at"
        )
        .unwrap();
        assert_eq!(rows, [("recent".into(), false), ("new".into(), true)]);

        // The same database again, now with tokens to load.
        start_and_stop(dir.path(), &dsn);
    })
    .await;

    db_execute!(
        &admin,
        &format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")
    )
    .unwrap();
    result.unwrap();
}
