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

use base64::Engine;
use chatmail_auth::{normalize_username, AuthContext};
use chatmail_config::CredentialPolicy;
use chatmail_db::{BandwidthCategory, DbPool};
use chatmail_delivery::DeliveryContext;
use chatmail_pgp::{enforce_encryption, enforce_encryption_file, EnforceOptions};
use chatmail_state::AppState;
use chatmail_storage::{deliver_local_messages, deliver_local_messages_from_staged_file};
use chatmail_types::{ChatmailError, Result};
use rustls::ServerConfig;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

use crate::data_limit::{
    parse_smtp_size_parameter, read_smtp_data_spooled, SmtpPayload, StagedSmtpFile,
};
use crate::protocol::{
    check_inbound_mail_from, check_inbound_rcpt_local, check_outbound_rcpt_federation,
    check_submission_mail_from_identity, validate_submission_headers,
};

#[derive(Clone)]
pub struct SmtpSessionConfig {
    pub hostname: String,
    pub primary_domain: String,
    pub local_domains: Vec<String>,
    pub jit_domain: Option<String>,
    pub credential_policy: CredentialPolicy,
    /// Submission (587/465): AUTH required, PGP + From/envelope checks.
    pub require_auth: bool,
    /// Prometheus label (`smtp` / `submission`), matches Madmail endpoint name.
    pub module: &'static str,
    /// TLS upgrade on cleartext submission (port 587); not used on implicit-TLS :465.
    pub starttls_config: Option<Arc<ServerConfig>>,
}

pub struct SmtpSession {
    pub ctx: Arc<AppState>,
    pub pool: DbPool,
    pub cfg: SmtpSessionConfig,
    authenticated_user: Option<String>,
    transport_authenticated: Option<Arc<std::sync::atomic::AtomicBool>>,
    mail_from: String,
    /// Whether MAIL was accepted; `mail_from` is empty for a null reverse-path.
    mail_accepted: bool,
    rcpt_to: Vec<String>,
    seen_ehlo: bool,
}

impl SmtpSession {
    pub fn new(ctx: Arc<AppState>, pool: DbPool, cfg: SmtpSessionConfig) -> Self {
        Self {
            ctx,
            pool,
            cfg,
            authenticated_user: None,
            transport_authenticated: None,
            mail_from: String::new(),
            mail_accepted: false,
            rcpt_to: Vec::new(),
            seen_ehlo: false,
        }
    }

    /// Serve bytes from a trusted TLS-terminated transport. Caller must establish
    /// confidentiality before invoking this entry point; STARTTLS is unavailable.
    pub async fn handle_secure_transport<S>(
        &mut self,
        stream: S,
        authenticated: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        self.cfg.starttls_config = None;
        self.transport_authenticated = Some(authenticated);
        let (reader, writer) = tokio::io::split(stream);
        self.serve(reader, writer, true).await
    }

    pub async fn handle_connection(&mut self, stream: TcpStream) -> Result<()> {
        if self.cfg.starttls_config.is_some() {
            self.serve_with_starttls_upgrade(stream).await
        } else {
            let (reader, writer) = tokio::io::split(stream);
            self.serve(reader, writer, false).await
        }
    }

    /// Serve one already-TLS-terminated connection.
    ///
    /// Generic over the stream so the shared-port demux can pass a reader that has
    /// already buffered the client's first bytes while identifying the protocol.
    pub async fn handle_tls_connection<S>(&mut self, stream: S) -> Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let (reader, writer) = tokio::io::split(stream);
        self.serve(reader, writer, true).await
    }

    async fn serve_with_starttls_upgrade(&mut self, stream: TcpStream) -> Result<()> {
        let (reader, mut writer) = tokio::io::split(stream);
        let mut lines = BufReader::new(reader);

        writer
            .write_all(format!("220 {} ESMTP\r\n", self.cfg.hostname).as_bytes())
            .await?;

        loop {
            let mut line = String::new();
            if lines.read_line(&mut line).await? == 0 {
                break;
            }
            let line = line.trim_end().to_string();
            if line.is_empty() {
                continue;
            }
            let cmd = line
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            match cmd.as_str() {
                "EHLO" | "HELO" => {
                    self.seen_ehlo = true;
                    writer.write_all(self.format_ehlo(false).as_bytes()).await?;
                }
                "STARTTLS" => {
                    let Some(cfg) = self.cfg.starttls_config.clone() else {
                        writer
                            .write_all(b"502 5.5.1 STARTTLS not available\r\n")
                            .await?;
                        continue;
                    };
                    writer
                        .write_all(b"220 2.0.0 Ready to start TLS\r\n")
                        .await?;
                    writer.flush().await?;
                    let reader = lines.into_inner();
                    let stream = reader.unsplit(writer);
                    let acceptor = TlsAcceptor::from(cfg);
                    let tls = acceptor
                        .accept(stream)
                        .await
                        .map_err(|e| ChatmailError::protocol(format!("STARTTLS failed: {e}")))?;
                    self.seen_ehlo = false;
                    return self.handle_tls_connection(tls).await;
                }
                "AUTH" if line.to_ascii_uppercase().starts_with("AUTH PLAIN") => {
                    writer
                        .write_all(b"530 5.7.0 Must issue a STARTTLS command first\r\n")
                        .await?;
                }
                "QUIT" => {
                    writer.write_all(b"221 2.0.0 Bye\r\n").await?;
                    break;
                }
                "NOOP" => writer.write_all(b"250 2.0.0 OK\r\n").await?,
                _ => {
                    writer
                        .write_all(b"502 5.5.1 Command not implemented\r\n")
                        .await?;
                }
            }
        }
        Ok(())
    }

    fn format_ehlo(&self, tls_active: bool) -> String {
        let mut out = format!("250-{}\r\n", self.cfg.hostname);
        if !tls_active && self.cfg.starttls_config.is_some() {
            out.push_str("250-STARTTLS\r\n");
        }
        out.push_str("250-PIPELINING\r\n");
        out.push_str(&format!(
            "250-SIZE {}\r\n",
            self.ctx.message_size.effective()
        ));
        if tls_active || self.cfg.starttls_config.is_none() {
            out.push_str("250-AUTH PLAIN\r\n");
        }
        out.push_str("250 OK\r\n");
        out
    }

    async fn serve<R, W>(&mut self, reader: R, raw_writer: W, tls_active: bool) -> Result<()>
    where
        R: tokio::io::AsyncRead + Unpin,
        W: AsyncWriteExt + Unpin,
    {
        let mut reader = BufReader::with_capacity(64 * 1024, reader);
        let mut writer = BufWriter::with_capacity(16 * 1024, raw_writer);
        let mut declared_size: Option<u64> = None;

        // RFC 8314: banner on cleartext and on implicit TLS (:465); skip duplicate after STARTTLS upgrade.
        if !tls_active || self.cfg.starttls_config.is_none() {
            writer
                .write_all(format!("220 {} ESMTP\r\n", self.cfg.hostname).as_bytes())
                .await?;
            writer.flush().await?;
        }

        let mut raw_line = String::with_capacity(256);
        let mut rcpt_replies: Vec<u8> = Vec::with_capacity(4096);
        loop {
            raw_line.clear();
            if reader.read_line(&mut raw_line).await? == 0 {
                break;
            }
            let line = raw_line.trim_end();
            if line.is_empty() {
                continue;
            }
            let cmd_raw = line.split_whitespace().next().unwrap_or("");
            let mut defer_flush = false;
            if cmd_raw.eq_ignore_ascii_case("RCPT") {
                rcpt_replies.clear();
                // Process the current RCPT line AND any additional pipelined RCPT lines already
                // buffered in `reader` synchronously in one shot, avoiding Tokio's 128-op
                // cooperative preemption budget kicking the SMTP task behind 200-500 IMAP tasks.
                let mut process_rcpt = |rcpt_line: &str, out: &mut Vec<u8>| -> Result<()> {
                    if !self.mail_accepted {
                        out.extend_from_slice(b"503 5.5.1 MAIL first\r\n");
                        chatmail_metrics::record_smtp_failed_command(
                            self.cfg.module,
                            "RCPT",
                            503,
                            "5.5.1",
                        );
                        return Ok(());
                    }
                    let rcpt = match parse_path_addr(rcpt_line, "TO:") {
                        Ok(a) => match normalize_username(&a) {
                            Ok(r) => r,
                            Err(e) => {
                                out.extend_from_slice(b"501 5.5.4 Bad address\r\n");
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "RCPT",
                                    501,
                                    "5.5.4",
                                );
                                return Err(e);
                            }
                        },
                        Err(e) => {
                            out.extend_from_slice(b"501 5.5.4 Bad address\r\n");
                            chatmail_metrics::record_smtp_failed_command(
                                self.cfg.module,
                                "RCPT",
                                501,
                                "5.5.4",
                            );
                            return Err(e);
                        }
                    };
                    if !self.cfg.require_auth {
                        if let Err(ChatmailError::Protocol(_)) = check_inbound_rcpt_local(
                            &rcpt,
                            &self.cfg.local_domains,
                            self.ctx.inbound_remote_rcpt.allowed(),
                        ) {
                            out.extend_from_slice(b"550 5.7.1 Relaying denied\r\n");
                            chatmail_metrics::record_smtp_failed_command(
                                self.cfg.module,
                                "RCPT",
                                550,
                                "5.7.1",
                            );
                            return Ok(());
                        }
                    }
                    if let Err(ChatmailError::FederationRejected(_)) =
                        check_outbound_rcpt_federation(
                            &self.ctx.federation_policy,
                            &self.cfg.local_domains,
                            &rcpt,
                        )
                    {
                        out.extend_from_slice(b"550 5.7.1 Policy Rejection\r\n");
                        chatmail_metrics::record_smtp_failed_command(
                            self.cfg.module,
                            "RCPT",
                            550,
                            "5.7.1",
                        );
                        return Ok(());
                    }
                    self.rcpt_to.push(rcpt);
                    out.extend_from_slice(b"250 2.1.5 OK\r\n");
                    Ok(())
                };

                let mut fatal_err = process_rcpt(line, &mut rcpt_replies).err();
                if fatal_err.is_none() {
                    let mut consumed = 0usize;
                    {
                        let buf = reader.buffer();
                        let mut pos = 0usize;
                        while let Some(rel_nl) = buf[pos..].iter().position(|&b| b == b'\n') {
                            let line_bytes = &buf[pos..pos + rel_nl];
                            let trimmed = line_bytes.strip_suffix(b"\r").unwrap_or(line_bytes);
                            // Only consume contiguous pipelined RCPT lines; stop before DATA/etc.
                            let is_rcpt = trimmed.len() >= 4
                                && trimmed[..4].eq_ignore_ascii_case(b"RCPT")
                                && (trimmed.len() == 4
                                    || trimmed[4].is_ascii_whitespace()
                                    || trimmed[4] == b':');
                            if !is_rcpt {
                                break;
                            }
                            let Ok(next_line) = std::str::from_utf8(trimmed) else {
                                break;
                            };
                            pos += rel_nl + 1;
                            consumed = pos;
                            if let Err(e) = process_rcpt(next_line, &mut rcpt_replies) {
                                fatal_err = Some(e);
                                break;
                            }
                        }
                    }
                    if consumed > 0 {
                        reader.consume(consumed);
                    }
                }

                writer.write_all(&rcpt_replies).await?;
                if let Some(e) = fatal_err {
                    writer.flush().await?;
                    return Err(e);
                }
                if reader.buffer().is_empty() {
                    writer.flush().await?;
                }
                continue;
            }
            let cmd = cmd_raw.to_ascii_uppercase();
            match cmd.as_str() {
                "EHLO" | "HELO" => {
                    self.seen_ehlo = true;
                    writer
                        .write_all(self.format_ehlo(tls_active).as_bytes())
                        .await?;
                }
                "STARTTLS" => {
                    if tls_active {
                        writer
                            .write_all(b"503 5.5.1 STARTTLS already active\r\n")
                            .await?;
                    } else {
                        writer
                            .write_all(b"502 5.5.1 STARTTLS not available\r\n")
                            .await?;
                    }
                }
                "AUTH" if line.to_ascii_uppercase().starts_with("AUTH PLAIN") => {
                    if self.cfg.starttls_config.is_some() && !tls_active {
                        writer
                            .write_all(b"530 5.7.0 Must issue a STARTTLS command first\r\n")
                            .await?;
                    } else {
                        let user = match parse_auth_plain(line) {
                            Ok(u) => u,
                            Err(e) => {
                                writer.write_all(b"501 5.5.4 Bad AUTH\r\n").await?;
                                writer.flush().await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "AUTH",
                                    501,
                                    "5.5.4",
                                );
                                return Err(e);
                            }
                        };
                        let auth = AuthContext {
                            pool: self.pool.clone(),
                            state: Arc::clone(&self.ctx),
                            primary_domain: self.cfg.primary_domain.clone(),
                            jit_domain: self.cfg.jit_domain.clone(),
                            credential_policy: self.cfg.credential_policy,
                        };
                        if let Err(e) = chatmail_auth::authenticate(&auth, &user.0, &user.1).await {
                            chatmail_metrics::record_smtp_failed_login(self.cfg.module);
                            writer
                                .write_all(b"535 5.7.8 Invalid credentials\r\n")
                                .await?;
                            tracing::debug!(error = %e, "SMTP AUTH failed");
                        } else {
                            self.authenticated_user = Some(normalize_username(&user.0)?);
                            if let Some(flag) = &self.transport_authenticated {
                                flag.store(true, std::sync::atomic::Ordering::Release);
                            }
                            writer
                                .write_all(b"235 2.7.0 Authentication successful\r\n")
                                .await?;
                        }
                    }
                }
                "MAIL" => {
                    declared_size = None;
                    self.mail_accepted = false;
                    if !self.seen_ehlo {
                        writer.write_all(b"503 5.5.1 EHLO first\r\n").await?;
                        chatmail_metrics::record_smtp_failed_command(
                            self.cfg.module,
                            "MAIL",
                            503,
                            "5.5.1",
                        );
                    } else if self.cfg.require_auth && self.authenticated_user.is_none() {
                        writer
                            .write_all(b"530 5.7.0 Authentication required\r\n")
                            .await?;
                        chatmail_metrics::record_smtp_failed_command(
                            self.cfg.module,
                            "MAIL",
                            530,
                            "5.7.0",
                        );
                    } else {
                        match parse_path_addr(line, "FROM:") {
                            Ok(addr) => self.mail_from = addr,
                            Err(e) => {
                                writer.write_all(b"501 5.5.4 Bad address\r\n").await?;
                                writer.flush().await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "MAIL",
                                    501,
                                    "5.5.4",
                                );
                                return Err(e);
                            }
                        }
                        let mut mail_ok = true;
                        // Submission: envelope sender must be the authenticated identity
                        // (TDD 02-smtp-server / Madmail authorize_sender).
                        if self.cfg.require_auth {
                            if let Some(auth_user) = self.authenticated_user.as_deref() {
                                match check_submission_mail_from_identity(
                                    auth_user,
                                    &self.mail_from,
                                ) {
                                    Ok(normalized) => self.mail_from = normalized,
                                    Err(ChatmailError::UnauthorizedSender) => {
                                        writer
                                            .write_all(
                                                b"553 5.7.0 Unauthorized use of sender address\r\n",
                                            )
                                            .await?;
                                        chatmail_metrics::record_smtp_failed_command(
                                            self.cfg.module,
                                            "MAIL",
                                            553,
                                            "5.7.0",
                                        );
                                        self.mail_from.clear();
                                        mail_ok = false;
                                    }
                                    Err(e) => {
                                        writer.flush().await?;
                                        return Err(e);
                                    }
                                }
                            }
                        }
                        if mail_ok {
                            match parse_smtp_size_parameter(line) {
                                Ok(Some(declared))
                                    if declared > self.ctx.message_size.effective() =>
                                {
                                    writer
                                        .write_all(
                                            format!("{}\r\n", chatmail_types::MESSAGE_FILE_TOO_BIG)
                                                .as_bytes(),
                                        )
                                        .await?;
                                    chatmail_metrics::record_smtp_failed_command(
                                        self.cfg.module,
                                        "MAIL",
                                        552,
                                        "5.3.4",
                                    );
                                    self.mail_from.clear();
                                    mail_ok = false;
                                }
                                Ok(declared) => declared_size = declared,
                                Err(_) => {
                                    writer.write_all(b"501 5.5.4 Bad SIZE\r\n").await?;
                                    chatmail_metrics::record_smtp_failed_command(
                                        self.cfg.module,
                                        "MAIL",
                                        501,
                                        "5.5.4",
                                    );
                                    self.mail_from.clear();
                                    mail_ok = false;
                                }
                            }
                        }
                        if mail_ok && !self.cfg.require_auth {
                            let policy_mode = self.ctx.federation_policy.global_mode();
                            if check_inbound_mail_from(
                                &self.mail_from,
                                &self.ctx.federation_policy,
                                &self.cfg.local_domains,
                                policy_mode,
                            )
                            .is_err()
                            {
                                writer.write_all(b"554 5.7.1 Policy Rejection\r\n").await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "MAIL",
                                    554,
                                    "5.7.1",
                                );
                                self.mail_from.clear();
                                mail_ok = false;
                            }
                        }
                        if mail_ok {
                            chatmail_metrics::record_smtp_started(self.cfg.module);
                            self.mail_accepted = true;
                            writer.write_all(b"250 2.1.0 OK\r\n").await?;
                            defer_flush = true;
                        }
                    }
                }
                "DATA" => {
                    if self.rcpt_to.is_empty() {
                        writer.write_all(b"503 5.5.1 RCPT first\r\n").await?;
                        chatmail_metrics::record_smtp_failed_command(
                            self.cfg.module,
                            "DATA",
                            503,
                            "5.5.1",
                        );
                    } else {
                        writer.write_all(b"354 Start mail input\r\n").await?;
                        writer.flush().await?;
                        let max_bytes = self.ctx.message_size.effective();
                        let stage_dir = self
                            .ctx
                            .mailbox_store
                            .state_dir()
                            .join("blobs")
                            .join(".smtp_staging");
                        let payload = match read_smtp_data_spooled(
                            &mut reader,
                            max_bytes,
                            declared_size.take(),
                            &stage_dir,
                        )
                        .await
                        {
                            Ok(p) => p,
                            Err(ChatmailError::MessageTooLarge) => {
                                writer
                                    .write_all(
                                        format!("{}\r\n", chatmail_types::MESSAGE_FILE_TOO_BIG)
                                            .as_bytes(),
                                    )
                                    .await?;
                                writer.flush().await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    552,
                                    "5.3.4",
                                );
                                self.mail_from.clear();
                                self.mail_accepted = false;
                                self.rcpt_to.clear();
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        match self.ingest_payload(payload).await {
                            Ok(()) => {
                                chatmail_metrics::record_smtp_completed(self.cfg.module);
                                writer.write_all(b"250 2.0.0 OK\r\n").await?;
                            }
                            Err(ChatmailError::EncryptionNeeded(_)) => {
                                writer.write_all(b"523 5.7.1 Encryption Needed\r\n").await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    523,
                                    "5.7.1",
                                );
                            }
                            Err(ChatmailError::MessageTooLarge) => {
                                writer
                                    .write_all(
                                        format!("{}\r\n", chatmail_types::MESSAGE_FILE_TOO_BIG)
                                            .as_bytes(),
                                    )
                                    .await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    552,
                                    "5.3.4",
                                );
                            }
                            Err(ChatmailError::QuotaExceeded { .. }) => {
                                writer.write_all(b"552 5.2.2 Quota exceeded\r\n").await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    552,
                                    "5.2.2",
                                );
                            }
                            Err(ChatmailError::FederationRejected(_)) => {
                                writer.write_all(b"550 5.7.1 Policy Rejection\r\n").await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    550,
                                    "5.7.1",
                                );
                            }
                            Err(ChatmailError::UnauthorizedSender) => {
                                writer
                                    .write_all(b"553 5.7.0 Unauthorized use of sender address\r\n")
                                    .await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    553,
                                    "5.7.0",
                                );
                            }
                            Err(ChatmailError::Protocol(_)) => {
                                writer
                                    .write_all(
                                        b"554 5.6.0 From header does not match envelope sender\r\n",
                                    )
                                    .await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    554,
                                    "5.6.0",
                                );
                            }
                            Err(_) => {
                                writer.write_all(b"451 4.0.0 Temporary failure\r\n").await?;
                                chatmail_metrics::record_smtp_failed_command(
                                    self.cfg.module,
                                    "DATA",
                                    451,
                                    "4.0.0",
                                );
                            }
                        }
                        self.mail_from.clear();
                        self.mail_accepted = false;
                        self.rcpt_to.clear();
                    }
                }
                "QUIT" => {
                    writer.write_all(b"221 2.0.0 Bye\r\n").await?;
                    writer.flush().await?;
                    break;
                }
                "RSET" => {
                    if self.mail_accepted || !self.rcpt_to.is_empty() {
                        chatmail_metrics::record_smtp_aborted(self.cfg.module);
                    }
                    self.mail_from.clear();
                    self.mail_accepted = false;
                    self.rcpt_to.clear();
                    declared_size = None;
                    writer.write_all(b"250 2.0.0 OK\r\n").await?;
                }
                "NOOP" => writer.write_all(b"250 2.0.0 OK\r\n").await?,
                _ => {
                    writer
                        .write_all(b"502 5.5.1 Command not implemented\r\n")
                        .await?
                }
            }
            // RFC 2920 PIPELINING: batch MAIL/RCPT replies when further commands are already
            // buffered on the socket; otherwise flush immediately for non-pipelining clients.
            if !defer_flush || reader.buffer().is_empty() {
                writer.flush().await?;
            }
        }
        Ok(())
    }

    async fn ingest_payload(&self, payload: SmtpPayload) -> Result<()> {
        let size = match &payload {
            SmtpPayload::InMemory(data) => data.len() as u64,
            SmtpPayload::Staged(staged) => staged.size(),
        };
        // Mail from other servers counts for the site only: it arrives once however many
        // local recipients it has, and none of them caused it.
        let (user, category) = if self.cfg.require_auth {
            (self.authenticated_user.as_deref(), BandwidthCategory::Smtp)
        } else {
            (None, BandwidthCategory::Federation)
        };
        self.ctx.bandwidth.record_in(user, category, size);
        match payload {
            SmtpPayload::InMemory(data) => self.ingest_data(&data).await,
            SmtpPayload::Staged(staged) => self.ingest_staged(&staged).await,
        }
    }

    async fn ingest_staged(&self, staged: &StagedSmtpFile) -> Result<()> {
        let size = staged.size();
        self.ctx
            .check_message_size(usize::try_from(size).unwrap_or(usize::MAX))?;

        if self.cfg.require_auth {
            validate_submission_headers(
                staged.header_prefix(),
                &self.mail_from,
                self.authenticated_user.as_deref(),
            )?;
            let path = staged.path().to_path_buf();
            // `enforce_encryption_file` only inspects `mail_from`; avoid cloning
            // potentially hundreds of group recipients on every submission.
            let opts = EnforceOptions {
                mail_from: self.mail_from.clone(),
                recipients: Vec::new(),
            };
            tokio::task::spawn_blocking(move || enforce_encryption_file(&path, &opts))
                .await
                .map_err(|e| ChatmailError::storage(format!("pgp check join: {e}")))??;

            let delivery = DeliveryContext {
                pool: self.pool.clone(),
                state: Arc::clone(&self.ctx),
                primary_domain: self.cfg.primary_domain.clone(),
                local_domains: self.cfg.local_domains.clone(),
                dkim: None,
            };
            delivery
                .submit_authenticated_staged(&self.mail_from, &self.rcpt_to, staged.path(), size)
                .await?;
            chatmail_db::record_smtp_accepted(true);
            return Ok(());
        }

        // Inbound (port 25 / unauthenticated) staged path.
        if chatmail_db::is_federation_sender_blocked(&self.mail_from) {
            tracing::debug!(from = %self.mail_from, "silently dropped inbound from blocked sender");
            return Ok(());
        }

        let path = staged.path().to_path_buf();
        let opts = EnforceOptions {
            mail_from: self.mail_from.clone(),
            recipients: Vec::new(),
        };
        tokio::task::spawn_blocking(move || enforce_encryption_file(&path, &opts))
            .await
            .map_err(|e| ChatmailError::storage(format!("pgp check join: {e}")))??;

        let delivery = DeliveryContext {
            pool: self.pool.clone(),
            state: Arc::clone(&self.ctx),
            primary_domain: self.cfg.primary_domain.clone(),
            local_domains: self.cfg.local_domains.clone(),
            dkim: None,
        };

        let mut local_deliveries: Vec<(String, String)> = Vec::new();
        let mut remote_rcpts: Vec<String> = Vec::new();

        for rcpt in &self.rcpt_to {
            let rcpt = normalize_username(rcpt)?;
            self.ctx.check_quota(&rcpt, size, "smtp.inbound")?;
            if delivery.is_local(&rcpt) {
                if !self
                    .ctx
                    .auth
                    .local_recipient_allowed_or_db(&self.pool, &rcpt)
                    .await
                {
                    tracing::debug!(rcpt = %rcpt, "silently dropped inbound local delivery");
                    continue;
                }
                local_deliveries.push((rcpt, uuid::Uuid::new_v4().to_string()));
            } else if self
                .ctx
                .federation_silent_dismiss
                .is_dismissed(&rcpt, &self.cfg.local_domains)
            {
                tracing::debug!(rcpt = %rcpt, "silently dismissed outbound federation message");
            } else {
                remote_rcpts.push(rcpt);
            }
        }

        if !remote_rcpts.is_empty() && self.ctx.inbound_remote_rcpt.allowed() {
            let raw = tokio::fs::read(staged.path()).await?;
            delivery
                .enqueue_remote_batch(&self.mail_from, &remote_rcpts, &raw)
                .await?;
        }

        if !local_deliveries.is_empty() {
            let local_n = local_deliveries.len();
            let outcome = deliver_local_messages_from_staged_file(
                &self.ctx.mailbox_store,
                staged.path(),
                size,
                &local_deliveries,
            )
            .await?;
            let push_enabled = self.ctx.is_push_enabled(&self.pool).await;
            for (rcpt, msg_id) in &outcome.delivered {
                self.ctx.quota.record_write(rcpt, size);
                self.ctx.events.notify_new_message(rcpt, msg_id);
                if push_enabled && !self.mail_from.eq_ignore_ascii_case(rcpt) {
                    self.ctx.push.notify_inbound(rcpt);
                }
            }
            if !outcome.failed.is_empty() {
                return Err(ChatmailError::storage(format!(
                    "local delivery failed for {} of {} recipient(s)",
                    outcome.failed.len(),
                    local_n
                )));
            }
        }
        chatmail_db::record_inbound_delivery();
        if let Some((_, sender_domain)) = self.mail_from.rsplit_once('@') {
            let sender_domain = sender_domain.to_ascii_lowercase();
            if !sender_domain.is_empty() {
                self.ctx
                    .federation_tracker
                    .record_success(&sender_domain, 0, "");
            }
        }
        chatmail_db::record_smtp_accepted(false);
        Ok(())
    }

    async fn ingest_data(&self, data: &[u8]) -> Result<()> {
        self.ctx.check_message_size(data.len())?;

        // Authenticated submission (587/465) — same path as WebSMTP.
        if self.cfg.require_auth {
            validate_submission_headers(data, &self.mail_from, self.authenticated_user.as_deref())?;
            enforce_encryption(
                data,
                &EnforceOptions {
                    mail_from: self.mail_from.clone(),
                    recipients: Vec::new(),
                },
            )?;
            let delivery = DeliveryContext {
                pool: self.pool.clone(),
                state: Arc::clone(&self.ctx),
                primary_domain: self.cfg.primary_domain.clone(),
                local_domains: self.cfg.local_domains.clone(),
                dkim: None,
            };
            delivery
                .submit_authenticated(&self.mail_from, &self.rcpt_to, data)
                .await?;
            chatmail_db::record_smtp_accepted(true);
            return Ok(());
        }

        // ── Inbound (port 25 / unauthenticated) ───────────────────────────
        if chatmail_db::is_federation_sender_blocked(&self.mail_from) {
            tracing::debug!(from = %self.mail_from, "silently dropped inbound from blocked sender");
            return Ok(());
        }

        enforce_encryption(
            data,
            &EnforceOptions {
                mail_from: self.mail_from.clone(),
                recipients: Vec::new(),
            },
        )?;

        let delivery = DeliveryContext {
            pool: self.pool.clone(),
            state: Arc::clone(&self.ctx),
            primary_domain: self.cfg.primary_domain.clone(),
            local_domains: self.cfg.local_domains.clone(),
            dkim: None,
        };

        let ingest_start = std::time::Instant::now();
        let total_rcpts = self.rcpt_to.len();
        let mut local_deliveries: Vec<(String, String)> = Vec::new();
        let mut remote_rcpts: Vec<String> = Vec::new();

        for rcpt in &self.rcpt_to {
            let rcpt = normalize_username(rcpt)?;
            self.ctx
                .check_quota(&rcpt, data.len() as u64, "smtp.inbound")?;
            if delivery.is_local(&rcpt) {
                if !self
                    .ctx
                    .auth
                    .local_recipient_allowed_or_db(&self.pool, &rcpt)
                    .await
                {
                    tracing::debug!(rcpt = %rcpt, "silently dropped inbound local delivery");
                    continue;
                }
                local_deliveries.push((rcpt, uuid::Uuid::new_v4().to_string()));
            } else if self
                .ctx
                .federation_silent_dismiss
                .is_dismissed(&rcpt, &self.cfg.local_domains)
            {
                tracing::debug!(rcpt = %rcpt, "silently dismissed outbound federation message");
            } else {
                remote_rcpts.push(rcpt);
            }
        }

        // Federated group fan-out for remote recipients only when the operator
        // allows inbound remote RCPT (default off — anti open-relay).
        // Authenticated submission never reaches this path (`require_auth` early return).
        // Body is written once and hard-linked per remote recipient when enqueue runs.
        if !remote_rcpts.is_empty() && self.ctx.inbound_remote_rcpt.allowed() {
            delivery
                .enqueue_remote_batch(&self.mail_from, &remote_rcpts, data)
                .await?;
        } else if !remote_rcpts.is_empty() {
            tracing::debug!(
                n = remote_rcpts.len(),
                "inbound remote RCPT skipped (allow_inbound_remote_rcpt off)"
            );
        }

        let rcpt_phase = ingest_start.elapsed();
        if !local_deliveries.is_empty() {
            let local_n = local_deliveries.len();
            let deliver_start = std::time::Instant::now();
            let outcome =
                deliver_local_messages(&self.ctx.mailbox_store, &local_deliveries, data).await?;
            let deliver_ms = deliver_start.elapsed();
            let notify_start = std::time::Instant::now();
            let push_enabled = self.ctx.is_push_enabled(&self.pool).await;
            for (rcpt, msg_id) in &outcome.delivered {
                self.ctx.quota.record_write(rcpt, data.len() as u64);
                self.ctx.events.notify_new_message(rcpt, msg_id);
                if push_enabled && !self.mail_from.eq_ignore_ascii_case(rcpt) {
                    self.ctx.push.notify_inbound(rcpt);
                }
            }
            if !outcome.failed.is_empty() {
                for (rcpt, _msg_id, err) in &outcome.failed {
                    tracing::warn!(rcpt = %rcpt, error = %err, "local delivery failed for recipient");
                }
                tracing::warn!(
                    delivered = outcome.delivered.len(),
                    failed = outcome.failed.len(),
                    "partial local fan-out: some recipients did not receive the message"
                );
                tracing::info!(
                    total_rcpts,
                    local_n,
                    delivered = outcome.delivered.len(),
                    failed = outcome.failed.len(),
                    rcpt_phase_ms = rcpt_phase.as_millis(),
                    deliver_ms = deliver_ms.as_millis(),
                    notify_ms = notify_start.elapsed().as_millis(),
                    ingest_ms = ingest_start.elapsed().as_millis(),
                    "SMTP local fan-out timing"
                );
                // Inbound DATA must not 250 when some local recipients missed the body (#115).
                return Err(ChatmailError::storage(format!(
                    "local delivery failed for {} of {} recipient(s)",
                    outcome.failed.len(),
                    local_n
                )));
            }
            tracing::info!(
                total_rcpts,
                local_n,
                delivered = outcome.delivered.len(),
                failed = outcome.failed.len(),
                rcpt_phase_ms = rcpt_phase.as_millis(),
                deliver_ms = deliver_ms.as_millis(),
                notify_ms = notify_start.elapsed().as_millis(),
                ingest_ms = ingest_start.elapsed().as_millis(),
                "SMTP local fan-out timing"
            );
        }
        chatmail_db::record_inbound_delivery();
        if let Some((_, sender_domain)) = self.mail_from.rsplit_once('@') {
            let sender_domain = sender_domain.to_ascii_lowercase();
            if !sender_domain.is_empty() {
                self.ctx
                    .federation_tracker
                    .record_success(&sender_domain, 0, "");
            }
        }
        chatmail_db::record_smtp_accepted(false);
        Ok(())
    }
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    hb.windows(nb.len())
        .position(|w| w.eq_ignore_ascii_case(nb))
}

fn parse_path_addr(line: &str, prefix: &str) -> Result<String> {
    let idx = find_ascii_case_insensitive(line, prefix)
        .ok_or_else(|| ChatmailError::protocol("bad address"))?;
    let rest = line[idx + prefix.len()..].trim();
    if let Some(inner) = rest.strip_prefix('<') {
        if let Some(close) = inner.find('>') {
            return Ok(inner[..close].to_string());
        }
    }
    let addr = rest
        .split_whitespace()
        .next()
        .unwrap_or(rest)
        .trim_matches(|c| c == '<' || c == '>');
    Ok(addr.to_string())
}

fn parse_auth_plain(line: &str) -> Result<(String, String)> {
    let b64 = line
        .split_whitespace()
        .nth(2)
        .ok_or_else(|| ChatmailError::protocol("AUTH PLAIN missing payload"))?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| ChatmailError::protocol(e.to_string()))?;
    let s = String::from_utf8_lossy(&decoded);
    let mut parts = s.split('\0');
    let _authz = parts.next();
    let user = parts
        .next()
        .ok_or_else(|| ChatmailError::protocol("no user"))?;
    let pass = parts
        .next()
        .ok_or_else(|| ChatmailError::protocol("no pass"))?;
    Ok((user.to_string(), pass.to_string()))
}

pub const PGP_MIME_BODY: &[u8] = b"From: sender@test\r\nTo: rcpt@test\r\nSubject: e\r\nContent-Type: multipart/encrypted; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nv\r\n--b\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--b--\r\n";

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    use chatmail_auth::hash_password;
    use std::net::TcpListener as StdListener;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[test]
    fn parse_path_addr_handles_ip_literal_with_size() {
        let line = "MAIL FROM:<user@[10.0.0.1]> SIZE=183";
        assert_eq!(parse_path_addr(line, "FROM:").unwrap(), "user@[10.0.0.1]");
        let rcpt = "RCPT TO:<peer@[10.0.0.2]>";
        assert_eq!(parse_path_addr(rcpt, "TO:").unwrap(), "peer@[10.0.0.2]");
    }

    #[tokio::test]
    async fn p4_ut03_test_smtp_state_machine_order() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let mut s = SmtpSession {
            ctx: Arc::new(chatmail_state::AppState::new("/tmp", pool.clone())),
            pool,
            cfg: SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: None,
            },
            authenticated_user: None,
            transport_authenticated: None,
            mail_from: String::new(),
            mail_accepted: false,
            rcpt_to: Vec::new(),
            seen_ehlo: false,
        };
        assert!(!s.seen_ehlo);
        s.seen_ehlo = true;
        s.mail_from = "a@test".into();
        s.rcpt_to.push("b@test".into());
        assert!(!s.mail_from.is_empty() && !s.rcpt_to.is_empty());
    }

    async fn smtp_dialog(
        cfg: SmtpSessionConfig,
        pool: DbPool,
        ctx: Arc<AppState>,
        script: &[&str],
    ) -> String {
        ctx.auth.hydrate(&pool).await.unwrap();

        let std_listener = StdListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();

        let pool_bg = pool.clone();
        let ctx_bg = Arc::clone(&ctx);
        let cfg_bg = cfg.clone();
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut session = SmtpSession::new(ctx_bg, pool_bg, cfg_bg);
            let _ = session.handle_connection(stream).await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut transcript = String::new();
        let mut buf = [0u8; 4096];

        for line in script {
            if *line == ".DATA_END" {
                stream.write_all(b".\r\n").await.unwrap();
                tokio::time::sleep(Duration::from_millis(40)).await;
                transcript.push_str(&read_smtp_chunk(&mut stream, &mut buf).await);
            } else if let Some(body) = line.strip_prefix("DATA:") {
                // Preserve blank lines (MIME header/body separators). Leading-dot
                // lines must be RFC 5321 dot-stuffed so the server does not treat
                // them as end-of-DATA.
                for part in body.split("\r\n") {
                    if part.starts_with('.') {
                        stream.write_all(b".").await.unwrap();
                    }
                    stream.write_all(part.as_bytes()).await.unwrap();
                    stream.write_all(b"\r\n").await.unwrap();
                }
            } else {
                stream.write_all(line.as_bytes()).await.unwrap();
                stream.write_all(b"\r\n").await.unwrap();
                tokio::time::sleep(Duration::from_millis(40)).await;
                transcript.push_str(&read_smtp_chunk(&mut stream, &mut buf).await);
            }
        }
        transcript
    }

    async fn read_smtp_chunk(stream: &mut TcpStream, buf: &mut [u8; 4096]) -> String {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut acc = String::new();
            loop {
                let n = stream.read(buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                acc.push_str(&String::from_utf8_lossy(&buf[..n]));
                if acc.contains("250 ")
                    || acc.contains("235 ")
                    || acc.contains("354 ")
                    || acc.contains("523 ")
                    || acc.contains("535 ")
                    || acc.contains("550 ")
                    || acc.contains("552 ")
                    || acc.contains("553 ")
                    || acc.contains("554 ")
                    || acc.contains("530 ")
                    || acc.contains("503 ")
                    || acc.contains("501 ")
                    || acc.contains("221 ")
                    || acc.contains("502 ")
                    || acc.contains("451 ")
                {
                    break;
                }
            }
            acc
        })
        .await
        .unwrap_or_default()
    }

    #[tokio::test]
    async fn p4_ut01_smtp_rejects_plaintext_with_523() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                "MAIL FROM:<sender@test>",
                "RCPT TO:<rcpt@test>",
                "DATA",
                "DATA:From: sender@test\r\nTo: rcpt@test\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\nhi",
                ".DATA_END",
            ],
        )
        .await;
        assert!(t.contains("523"), "got: {t}");
    }

    // Marker-only plaintext must get 523 once enforce_encryption rejects substring bypass.

    async fn smtp_data_transcript(data_body: &str) -> String {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let data_line = format!("DATA:{data_body}");
        smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                "MAIL FROM:<sender@test>",
                "RCPT TO:<rcpt@test>",
                "DATA",
                data_line.as_str(),
                ".DATA_END",
            ],
        )
        .await
    }

    fn assert_smtp_523(t: &str, case: &str) {
        assert!(
            t.contains("523"),
            "expected 523 Encryption Needed for {case}, got: {t}"
        );
    }

    /// text/plain with marker only in body must get 523 (not 250).
    #[tokio::test]
    async fn smtp_rejects_pgp_marker_in_body_only() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: hi\r\nContent-Type: text/plain\r\n\r\nHello\r\napplication/pgp-encrypted\r\n",
        )
        .await;
        assert_smtp_523(&t, "body-only marker bypass");
    }

    /// text/plain with marker only in Subject must get 523 (not 250).
    #[tokio::test]
    async fn smtp_rejects_pgp_marker_in_subject_only() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: application/pgp-encrypted subject-only\r\nContent-Type: text/plain\r\n\r\nplain body without token\r\n",
        )
        .await;
        assert_smtp_523(&t, "subject-only marker bypass");
    }

    /// marker only in X- header must get 523.
    #[tokio::test]
    async fn smtp_rejects_pgp_marker_in_x_header() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: hi\r\nX-Bypass: application/pgp-encrypted\r\nContent-Type: text/plain\r\n\r\nplain\r\n",
        )
        .await;
        assert_smtp_523(&t, "X-header marker bypass");
    }

    /// marker only as Content-Disposition filename must get 523.
    #[tokio::test]
    async fn smtp_rejects_pgp_marker_as_filename_param() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: hi\r\nContent-Type: text/plain\r\nContent-Disposition: inline; filename=\"application/pgp-encrypted\"\r\n\r\nplain\r\n",
        )
        .await;
        assert_smtp_523(&t, "filename= marker bypass");
    }

    /// marker only in Message-ID must get 523.
    #[tokio::test]
    async fn smtp_rejects_pgp_marker_in_message_id() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: hi\r\nMessage-ID: <application/pgp-encrypted@test>\r\nContent-Type: text/plain\r\n\r\nplain\r\n",
        )
        .await;
        assert_smtp_523(&t, "Message-ID marker bypass");
    }

    /// marker mid HTML body must get 523.
    #[tokio::test]
    async fn smtp_rejects_pgp_marker_in_html_body() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: hi\r\nContent-Type: text/html\r\n\r\n<html>application/pgp-encrypted</html>\r\n",
        )
        .await;
        assert_smtp_523(&t, "HTML body marker bypass");
    }

    /// Control: genuine cleartext still 523 (gate not inverted).
    #[tokio::test]
    async fn smtp_still_rejects_cleartext_without_marker() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: hi\r\nContent-Type: text/plain\r\n\r\nhello cleartext\r\n",
        )
        .await;
        assert_smtp_523(&t, "cleartext without marker");
    }

    /// Control: real PGP/MIME still accepted over SMTP (250, not 523).
    #[tokio::test]
    async fn smtp_still_accepts_real_pgp_mime() {
        let t = smtp_data_transcript(
            "From: sender@test\r\nTo: rcpt@test\r\nSubject: e\r\nContent-Type: multipart/encrypted; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nv\r\n--b\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--b--\r\n",
        )
        .await;
        assert!(
            !t.contains("523"),
            "real PGP/MIME must not get 523, got: {t}"
        );
        assert!(t.contains("250 2.0.0") || t.contains("250 "), "got: {t}");
    }

    #[tokio::test]
    async fn p4_submission_from_envelope_mismatch_554() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret").unwrap();
        chatmail_db::passwords::create_user(&pool, "sender@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let b64 = base64::engine::general_purpose::STANDARD.encode("\0sender@test\0secret");
        let auth = format!("AUTH PLAIN {b64}");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<sender@test>",
                "RCPT TO:<sender@test>",
                "DATA",
                "DATA:From: other@test\r\nTo: sender@test\r\nContent-Type: multipart/encrypted; boundary=b\r\n\r\n--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nv\r\n--b\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--b--\r\n",
                ".DATA_END",
            ],
        )
        .await;
        assert!(t.contains("554 5.6.0"), "got: {t}");
    }

    /// Shared submission config + AUTH PLAIN for identity-binding tests.
    /// AUTH always uses `users[0]`; additional entries are only created in the DB.
    async fn submission_auth_setup(
        users: &[(&str, &str)],
    ) -> (DbPool, Arc<AppState>, SmtpSessionConfig, String) {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        for (u, p) in users {
            let hash = hash_password(p).unwrap();
            chatmail_db::passwords::create_user(&pool, u, &hash)
                .await
                .unwrap();
        }
        let (auth_user, auth_pass) = users[0];
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let b64 =
            base64::engine::general_purpose::STANDARD.encode(format!("\0{auth_user}\0{auth_pass}"));
        let auth = format!("AUTH PLAIN {b64}");
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: true,
            module: "submission",
            starttls_config: None,
        };
        (pool, ctx, cfg, auth)
    }

    /// AUTH as A, MAIL FROM as A → accepted.
    #[tokio::test]
    async fn submission_mail_from_matches_auth_identity_ok() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<alice@test>"],
        )
        .await;
        assert!(
            t.contains("235 2.7.0") && t.contains("250 2.1.0"),
            "AUTH+MAIL FROM same identity must succeed: {t}"
        );
    }

    /// AUTH as A, MAIL FROM as other local user B → 553 (impersonation).
    #[tokio::test]
    async fn submission_mail_from_other_local_user_rejected() {
        let (pool, ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "other")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<bob@test>"],
        )
        .await;
        assert!(
            t.contains("553 5.7.0") && t.contains("Unauthorized use of sender address"),
            "forging other local user must be rejected: {t}"
        );
        assert!(
            !t.contains("250 2.1.0"),
            "MAIL FROM must not succeed after impersonation attempt: {t}"
        );
    }

    /// F-003 full attack path (must not return 250 OK on DATA):
    /// AUTH as A, MAIL FROM:<B>, From: B, encrypted-looking body.
    #[tokio::test]
    async fn f003_auth_a_mail_from_b_from_b_data_not_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let (pool, _ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "other")]).await;
        // Own AppState under temp dir so we can assert no maildir write for bob/alice.
        let ctx = Arc::new(AppState::new(dir.path(), pool.clone()));
        let body = std::str::from_utf8(PGP_MIME_BODY)
            .unwrap()
            .replace("sender@test", "bob@test")
            .replace("rcpt@test", "alice@test");
        let t = smtp_dialog(
            cfg,
            pool,
            ctx.clone(),
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<bob@test>",
                "RCPT TO:<alice@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(
            t.contains("553 5.7.0"),
            "F-003: forged MAIL FROM must be 553, got: {t}"
        );
        assert!(
            !t.contains("250 2.1.0"),
            "F-003: MAIL FROM must not be accepted: {t}"
        );
        assert!(
            !t.contains("354 "),
            "F-003: must not enter DATA after forged MAIL FROM: {t}"
        );
        assert!(
            !t.contains("250 2.0.0"),
            "F-003: DATA must not succeed (was the 250 OK bug): {t}"
        );
        for user in ["alice@test", "bob@test"] {
            let paths = ctx.mailbox_store.maildir_for_user(user);
            let n_new = std::fs::read_dir(&paths.new)
                .map(|d| d.count())
                .unwrap_or(0);
            let n_cur = std::fs::read_dir(&paths.cur)
                .map(|d| d.count())
                .unwrap_or(0);
            assert_eq!(
                n_new + n_cur,
                0,
                "F-003: no delivery for {user} after impersonation"
            );
        }
    }

    /// AUTH as A, MAIL FROM as external address → 553.
    #[tokio::test]
    async fn submission_mail_from_external_address_rejected() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<spoof@external.example>",
            ],
        )
        .await;
        assert!(
            t.contains("553 5.7.0"),
            "forging external MAIL FROM must be rejected: {t}"
        );
    }

    /// AUTH as A, MAIL FROM with different local-part same domain → 553.
    #[tokio::test]
    async fn submission_mail_from_different_local_part_rejected() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<alice2@test>"],
        )
        .await;
        assert!(t.contains("553 5.7.0"), "got: {t}");
    }

    /// AUTH as A, MAIL FROM with different domain but same local-part → 553.
    #[tokio::test]
    async fn submission_mail_from_different_domain_rejected() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<alice@other.test>"],
        )
        .await;
        assert!(t.contains("553 5.7.0"), "got: {t}");
    }

    /// Case folding: store lowercased, AUTH with mixed-case credentials, MAIL FROM lower → OK.
    #[tokio::test]
    async fn submission_mail_from_case_insensitive_auth_user() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret").unwrap();
        // Accounts are stored in normalized form; AUTH still accepts mixed case.
        chatmail_db::passwords::create_user(&pool, "alice@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let b64 = base64::engine::general_purpose::STANDARD.encode("\0Alice@Test\0secret");
        let auth = format!("AUTH PLAIN {b64}");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: None,
            },
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<alice@test>"],
        )
        .await;
        assert!(
            t.contains("235 2.7.0") && t.contains("250 2.1.0"),
            "case-insensitive AUTH + MAIL FROM must succeed: {t}"
        );
    }

    /// Case folding: AUTH lower, MAIL FROM mixed case → OK.
    #[tokio::test]
    async fn submission_mail_from_case_insensitive_envelope() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<Alice@Test>"],
        )
        .await;
        assert!(
            t.contains("250 2.1.0"),
            "case-insensitive envelope must succeed: {t}"
        );
    }

    /// Null reverse-path on submission → 553 (not owned / invalid identity).
    #[tokio::test]
    async fn submission_mail_from_null_sender_rejected() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(cfg, pool, ctx, &["EHLO client.test", &auth, "MAIL FROM:<>"]).await;
        assert!(
            t.contains("553 5.7.0"),
            "null reverse-path must not bypass identity binding: {t}"
        );
    }

    /// After a rejected forged MAIL FROM, a correct MAIL FROM still works (session recoverable).
    #[tokio::test]
    async fn submission_mail_from_recover_after_impersonation_reject() {
        let (pool, ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "x")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<bob@test>",
                "MAIL FROM:<alice@test>",
            ],
        )
        .await;
        assert!(
            t.contains("553 5.7.0"),
            "first MAIL FROM must be rejected: {t}"
        );
        // Second MAIL FROM should get 250 after the 553.
        let mail_oks: Vec<_> = t.match_indices("250 2.1.0").collect();
        assert!(
            !mail_oks.is_empty(),
            "correct MAIL FROM after reject must succeed: {t}"
        );
    }

    /// SASL PLAIN authzid ≠ authcid: identity is authcid; cannot MAIL FROM as authzid claim.
    /// Payload form: `\0authzid\0authcid\0password` (RFC 4616).
    #[tokio::test]
    async fn submission_authzid_claim_cannot_forge_mail_from() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret").unwrap();
        chatmail_db::passwords::create_user(&pool, "alice@test", &hash)
            .await
            .unwrap();
        chatmail_db::passwords::create_user(&pool, "bob@test", &hash_password("x").unwrap())
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        // RFC 4616: authzid UTF8NUL authcid UTF8NUL passwd (authzid claim = bob).
        // Server binds identity to authcid (alice), not the authzid claim.
        let b64 = base64::engine::general_purpose::STANDARD.encode("bob@test\0alice@test\0secret");
        let auth = format!("AUTH PLAIN {b64}");
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: true,
            module: "submission",
            starttls_config: None,
        };
        let t_forge = smtp_dialog(
            cfg.clone(),
            pool.clone(),
            Arc::clone(&ctx),
            &["EHLO client.test", &auth, "MAIL FROM:<bob@test>"],
        )
        .await;
        assert!(
            t_forge.contains("235 2.7.0"),
            "AUTH with non-empty authzid must still succeed as authcid: {t_forge}"
        );
        assert!(
            t_forge.contains("553 5.7.0"),
            "MAIL FROM as authzid must not override authcid identity: {t_forge}"
        );

        let t_ok = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<alice@test>"],
        )
        .await;
        assert!(
            t_ok.contains("250 2.1.0"),
            "MAIL FROM as authcid must succeed: {t_ok}"
        );
    }

    /// SIZE= on MAIL FROM must not skip identity check.
    #[tokio::test]
    async fn submission_mail_from_size_param_still_checks_identity() {
        let (pool, ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "x")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<bob@test> SIZE=1024"],
        )
        .await;
        assert!(
            t.contains("553 5.7.0"),
            "SIZE= must not bypass sender binding: {t}"
        );
    }

    /// Bare address (no angle brackets) still bound.
    #[tokio::test]
    async fn submission_mail_from_bare_address_still_bound() {
        let (pool, ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "x")]).await;
        let t_bad = smtp_dialog(
            cfg.clone(),
            pool.clone(),
            Arc::clone(&ctx),
            &["EHLO client.test", &auth, "MAIL FROM:bob@test"],
        )
        .await;
        assert!(
            t_bad.contains("553 5.7.0"),
            "bare forged address must be 553: {t_bad}"
        );
        let t_ok = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:alice@test"],
        )
        .await;
        assert!(
            t_ok.contains("250 2.1.0"),
            "bare matching address must be 250: {t_ok}"
        );
    }

    /// Subaddress / plus-tag is not an alias under strict equality.
    #[tokio::test]
    async fn submission_mail_from_subaddress_rejected() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", &auth, "MAIL FROM:<alice+tag@test>"],
        )
        .await;
        assert!(
            t.contains("553 5.7.0"),
            "subaddress is not authorized without aliases policy: {t}"
        );
    }

    /// After forged MAIL FROM rejected, RCPT must fail (no leftover envelope).
    #[tokio::test]
    async fn submission_rcpt_after_forged_mail_from_rejected() {
        let (pool, ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "x")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<bob@test>",
                "RCPT TO:<alice@test>",
            ],
        )
        .await;
        assert!(t.contains("553 5.7.0"), "forged MAIL FROM: {t}");
        assert!(
            t.contains("503 5.5.1"),
            "RCPT without accepted MAIL FROM must be 503: {t}"
        );
    }

    /// RSET clears envelope but not AUTH; binding still applies after RSET.
    #[tokio::test]
    async fn submission_rset_keeps_auth_binding() {
        let (pool, ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "x")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<alice@test>",
                "RSET",
                "MAIL FROM:<bob@test>",
            ],
        )
        .await;
        assert!(
            t.contains("250 2.1.0"),
            "first MAIL FROM as self must succeed: {t}"
        );
        assert!(
            t.contains("553 5.7.0"),
            "after RSET, forged MAIL FROM must still be 553: {t}"
        );
    }

    /// Matching AUTH + envelope, but MIME From forges B → 554 (header vs envelope).
    #[tokio::test]
    async fn submission_auth_ok_envelope_ok_from_header_forged_554() {
        let (pool, ctx, cfg, auth) =
            submission_auth_setup(&[("alice@test", "secret"), ("bob@test", "x")]).await;
        let body = std::str::from_utf8(PGP_MIME_BODY)
            .unwrap()
            .replace("sender@test", "bob@test")
            .replace("rcpt@test", "alice@test");
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<alice@test>",
                "RCPT TO:<alice@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(t.contains("250 2.1.0"), "MAIL FROM as self OK: {t}");
        assert!(
            t.contains("554 5.6.0"),
            "From header ≠ envelope must still be 554: {t}"
        );
        assert!(
            !t.contains("250 2.0.0"),
            "DATA must not accept mismatched From: {t}"
        );
    }

    /// Display-name From with correct mailbox still OK when envelope matches AUTH.
    #[tokio::test]
    async fn submission_from_display_name_matching_mailbox_ok() {
        let dir = tempfile::tempdir().unwrap();
        let (pool, _ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let ctx = Arc::new(AppState::new(dir.path(), pool.clone()));
        let body = "From: Alice Example <alice@test>\r\nTo: alice@test\r\nSubject: e\r\nContent-Type: multipart/encrypted; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nv\r\n--b\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--b--\r\n";
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<alice@test>",
                "RCPT TO:<alice@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(
            t.contains("250 2.0.0 OK"),
            "display-name From with matching addr must deliver: {t}"
        );
    }

    /// Display-name From with wrong mailbox rejected even if display text says "Alice".
    #[tokio::test]
    async fn submission_from_display_name_wrong_mailbox_rejected() {
        let (pool, ctx, cfg, auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let body = "From: Alice <bob@test>\r\nTo: alice@test\r\nSubject: e\r\nContent-Type: multipart/encrypted; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nv\r\n--b\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--b--\r\n";
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<alice@test>",
                "RCPT TO:<alice@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(
            t.contains("554 5.6.0"),
            "display-name cannot hide wrong mailbox: {t}"
        );
    }

    /// Full path: AUTH matches envelope matches From header → DATA OK.
    #[tokio::test]
    async fn submission_auth_envelope_from_aligned_data_ok() {
        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret").unwrap();
        chatmail_db::passwords::create_user(&pool, "alice@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(dir.path(), pool.clone()));
        let b64 = base64::engine::general_purpose::STANDARD.encode("\0alice@test\0secret");
        let auth = format!("AUTH PLAIN {b64}");
        let body = std::str::from_utf8(PGP_MIME_BODY)
            .unwrap()
            .replace("sender@test", "alice@test")
            .replace("rcpt@test", "alice@test");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<alice@test>",
                "RCPT TO:<alice@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(
            t.contains("250 2.0.0 OK"),
            "aligned submission must deliver: {t}"
        );
        assert!(!t.contains("553 "), "must not see unauthorized sender: {t}");
    }

    /// Inbound (no AUTH required) must still accept arbitrary MAIL FROM (not submission).
    #[tokio::test]
    async fn inbound_mail_from_not_bound_to_auth() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &["EHLO peer.test", "MAIL FROM:<stranger@peer.test>"],
        )
        .await;
        assert!(
            t.contains("250 2.1.0"),
            "inbound must not require AUTH identity match: {t}"
        );
        assert!(
            !t.contains("553 "),
            "inbound must not 553 on foreign FROM: {t}"
        );
    }

    /// Submission without AUTH still 530 (identity check is not a substitute for AUTH).
    #[tokio::test]
    async fn submission_mail_from_without_auth_still_530() {
        let (pool, ctx, cfg, _auth) = submission_auth_setup(&[("alice@test", "secret")]).await;
        let t = smtp_dialog(
            cfg,
            pool,
            ctx,
            &["EHLO client.test", "MAIL FROM:<alice@test>"],
        )
        .await;
        assert!(
            t.contains("530 5.7.0"),
            "submission without AUTH must require auth: {t}"
        );
    }

    /// Unauthenticated inbound rejects remote RCPT by default.
    #[tokio::test]
    async fn inbound_rejects_remote_rcpt_by_default() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        assert!(!ctx.inbound_remote_rcpt.allowed());
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                "MAIL FROM:<sender@foreign.test>",
                "RCPT TO:<victim@gmail.example>",
            ],
        )
        .await;
        assert!(
            t.contains("550 5.7.1 Relaying denied"),
            "expected relaying denied, got: {t}"
        );
        assert!(
            !t.contains("250 2.1.5"),
            "remote RCPT must not be accepted: {t}"
        );
    }

    /// Local RCPT still accepted on inbound when remote relay is closed,
    /// also after a null reverse-path as bounces use (RFC 5321 4.5.5).
    #[tokio::test]
    async fn inbound_accepts_local_rcpt_when_remote_relay_closed() {
        for mail_from in ["MAIL FROM:<sender@foreign.test>", "MAIL FROM:<>"] {
            let pool = chatmail_db::init_memory_db().await.unwrap();
            let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
            let t = smtp_dialog(
                SmtpSessionConfig {
                    hostname: "mx.test".into(),
                    primary_domain: "test".into(),
                    local_domains: vec!["test".into()],
                    jit_domain: None,
                    credential_policy: CredentialPolicy::default(),
                    require_auth: false,
                    module: "smtp",
                    starttls_config: None,
                },
                pool,
                ctx,
                &["EHLO client.test", mail_from, "RCPT TO:<user@test>"],
            )
            .await;
            assert!(
                t.contains("250 2.1.5 OK"),
                "local RCPT after {mail_from}: {t}"
            );
        }
    }

    /// Operator opt-in re-enables remote RCPT on inbound.
    #[tokio::test]
    async fn inbound_allows_remote_rcpt_when_enabled() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        ctx.inbound_remote_rcpt.set(true);
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                "MAIL FROM:<sender@foreign.test>",
                "RCPT TO:<victim@gmail.example>",
            ],
        )
        .await;
        assert!(
            t.contains("250 2.1.5 OK"),
            "remote RCPT should succeed when allow_inbound_remote_rcpt is on: {t}"
        );
        assert!(!t.contains("Relaying denied"), "got: {t}");
    }

    /// Authenticated submission always allows remote RCPT (not open relay).
    #[tokio::test]
    async fn submission_still_allows_remote_rcpt() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret").unwrap();
        chatmail_db::passwords::create_user(&pool, "u@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        assert!(!ctx.inbound_remote_rcpt.allowed());
        let b64 = base64::engine::general_purpose::STANDARD.encode("\0u@test\0secret");
        let auth = format!("AUTH PLAIN {b64}");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<u@test>",
                "RCPT TO:<remote@other.example>",
            ],
        )
        .await;
        assert!(
            t.contains("250 2.1.5 OK"),
            "submission remote RCPT must still work: {t}"
        );
    }

    #[tokio::test]
    async fn p4_inbound_federation_rejects_mail_from() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        ctx.federation_policy.add_exception("evil.test");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &["EHLO x", "MAIL FROM:<a@evil.test>"],
        )
        .await;
        assert!(t.contains("554 5.7.1"), "got: {t}");
    }

    #[tokio::test]
    async fn submission_silent_dismiss_accepts_without_local_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret").unwrap();
        chatmail_db::passwords::create_user(&pool, "u@test", &hash)
            .await
            .unwrap();

        let ctx = Arc::new(AppState::new(dir.path(), pool.clone()));
        ctx.federation_silent_dismiss
            .add(&pool, "1.1.1.1")
            .await
            .unwrap();

        let b64 = base64::engine::general_purpose::STANDARD.encode("\0u@test\0secret");
        let auth = format!("AUTH PLAIN {b64}");
        let body = std::str::from_utf8(PGP_MIME_BODY)
            .unwrap()
            .replace("sender@test", "u@test")
            .replace("rcpt@test", "peer@[1.1.1.1]");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: None,
            },
            pool,
            ctx.clone(),
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<u@test>",
                "RCPT TO:<peer@[1.1.1.1]>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
                "QUIT",
            ],
        )
        .await;
        assert!(t.contains("250 2.1.5 OK"), "RCPT should succeed: {t}");
        assert!(t.contains("250 2.0.0 OK"), "DATA should succeed: {t}");
        let paths = ctx.mailbox_store.maildir_for_user("u@test");
        let n_new = std::fs::read_dir(&paths.new)
            .map(|d| d.count())
            .unwrap_or(0);
        let n_cur = std::fs::read_dir(&paths.cur)
            .map(|d| d.count())
            .unwrap_or(0);
        assert_eq!(n_new + n_cur, 0, "remote dismiss must not store locally");
    }

    #[tokio::test]
    async fn p4_submission_delivers_encrypted_message() {
        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret").unwrap();
        chatmail_db::passwords::create_user(&pool, "u@test", &hash)
            .await
            .unwrap();

        let ctx = Arc::new(AppState::new(dir.path(), pool.clone()));
        let b64 = base64::engine::general_purpose::STANDARD.encode("\0u@test\0secret");
        let auth = format!("AUTH PLAIN {b64}");
        let body = std::str::from_utf8(PGP_MIME_BODY)
            .unwrap()
            .replace("sender@test", "u@test");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: None,
            },
            pool,
            ctx.clone(),
            &[
                "EHLO client.test",
                &auth,
                "MAIL FROM:<u@test>",
                "RCPT TO:<u@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
                "QUIT",
            ],
        )
        .await;
        assert!(t.contains("250 2.0.0 OK"), "got: {t}");
        let user = ctx
            .bandwidth
            .pending_user("u@test", BandwidthCategory::Smtp);
        assert!(user.bytes_in >= body.trim_end().len() as u64, "{user:?}");
        assert_eq!(user, ctx.bandwidth.pending_site(BandwidthCategory::Smtp));
        let paths = ctx.mailbox_store.maildir_for_user("u@test");
        let n_new = std::fs::read_dir(&paths.new)
            .map(|d| d.count())
            .unwrap_or(0);
        let n_cur = std::fs::read_dir(&paths.cur)
            .map(|d| d.count())
            .unwrap_or(0);
        assert!(
            n_new + n_cur >= 1,
            "expected maildir message in new/ or cur/"
        );
    }

    #[tokio::test]
    async fn p4_smtp_data_rejects_message_file_too_big() {
        use chatmail_config::AppConfig;
        use chatmail_types::MESSAGE_FILE_TOO_BIG;

        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let mut cfg = AppConfig::default();
        cfg.appendlimit = Some("2K".into());
        cfg.max_message_size = Some("2K".into());
        let ctx = Arc::new(AppState::with_quota_and_message_limit(
            dir.path(),
            chatmail_config::DEFAULT_QUOTA_BYTES,
            &cfg,
            pool.clone(),
        ));
        ctx.hydrate(&pool, &cfg).await.unwrap();

        let payload = "x".repeat(3000);
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                "MAIL FROM:<a@test>",
                "RCPT TO:<b@test>",
                "DATA",
                &format!("DATA:{payload}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(
            t.contains(MESSAGE_FILE_TOO_BIG),
            "expected size rejection, got: {t}"
        );
    }

    #[tokio::test]
    async fn p4_smtp_ehlo_advertises_configured_size() {
        use chatmail_config::AppConfig;

        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let mut cfg = AppConfig::default();
        cfg.max_message_size = Some("100M".into());
        let ctx = Arc::new(AppState::with_quota_and_message_limit(
            dir.path(),
            chatmail_config::DEFAULT_QUOTA_BYTES,
            &cfg,
            pool.clone(),
        ));
        ctx.hydrate(&pool, &cfg).await.unwrap();

        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &["EHLO client.test"],
        )
        .await;
        assert!(t.contains("SIZE 104857600"), "got: {t}");
    }

    #[tokio::test]
    async fn p4_smtp_mail_from_size_rejects_before_data() {
        use chatmail_config::AppConfig;
        use chatmail_types::MESSAGE_FILE_TOO_BIG;

        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let mut cfg = AppConfig::default();
        cfg.appendlimit = Some("2K".into());
        cfg.max_message_size = Some("2K".into());
        let ctx = Arc::new(AppState::with_quota_and_message_limit(
            dir.path(),
            chatmail_config::DEFAULT_QUOTA_BYTES,
            &cfg,
            pool.clone(),
        ));
        ctx.hydrate(&pool, &cfg).await.unwrap();

        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx,
            &[
                "EHLO client.test",
                "MAIL FROM:<a@test> SIZE=999999",
                "RCPT TO:<b@test>",
            ],
        )
        .await;
        assert!(
            t.contains(MESSAGE_FILE_TOO_BIG),
            "expected MAIL SIZE rejection, got: {t}"
        );
        assert!(!t.contains("354"), "should not reach DATA, got: {t}");
    }

    #[tokio::test]
    async fn inbound_silently_drops_unknown_local_user() {
        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(dir.path(), pool.clone()));
        let body = std::str::from_utf8(PGP_MIME_BODY).unwrap();
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx.clone(),
            &[
                "EHLO client.test",
                "MAIL FROM:<sender@peer.test>",
                "RCPT TO:<ghost@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(t.contains("250 2.0.0 OK"), "got: {t}");
        let paths = ctx.mailbox_store.maildir_for_user("ghost@test");
        let n = std::fs::read_dir(&paths.new)
            .map(|d| d.count())
            .unwrap_or(0)
            + std::fs::read_dir(&paths.cur)
                .map(|d| d.count())
                .unwrap_or(0);
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn inbound_silently_drops_admin_sender() {
        let dir = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("x").unwrap();
        chatmail_db::passwords::create_user(&pool, "u@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(dir.path(), pool.clone()));
        let body = std::str::from_utf8(PGP_MIME_BODY)
            .unwrap()
            .replace("sender@test", "admin@peer.test")
            .replace("rcpt@test", "u@test");
        let t = smtp_dialog(
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: false,
                module: "smtp",
                starttls_config: None,
            },
            pool,
            ctx.clone(),
            &[
                "EHLO client.test",
                "MAIL FROM:<admin@peer.test>",
                "RCPT TO:<u@test>",
                "DATA",
                &format!("DATA:{body}"),
                ".DATA_END",
            ],
        )
        .await;
        assert!(t.contains("250 2.0.0 OK"), "got: {t}");
        let paths = ctx.mailbox_store.maildir_for_user("u@test");
        let n = std::fs::read_dir(&paths.new)
            .map(|d| d.count())
            .unwrap_or(0)
            + std::fs::read_dir(&paths.cur)
                .map(|d| d.count())
                .unwrap_or(0);
        assert_eq!(n, 0);
    }

    fn loopback_tls_configs() -> (Arc<ServerConfig>, Arc<rustls::ClientConfig>) {
        use rcgen::generate_simple_self_signed;
        use rustls::crypto::aws_lc_rs::default_provider;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        use rustls::{ClientConfig, RootCertStore};

        let rc = generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = CertificateDer::from(rc.cert.der().to_vec());
        let key = PrivateKeyDer::Pkcs8(rc.key_pair.serialize_der().into());
        let provider = Arc::new(default_provider());
        let server = Arc::new(
            ServerConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.clone()], key)
                .unwrap(),
        );
        let mut roots = RootCertStore::empty();
        roots.add(cert).unwrap();
        let client = Arc::new(
            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        (server, client)
    }

    async fn read_smtp_until<S>(stream: &mut S, needle: &str) -> String
    where
        S: AsyncReadExt + Unpin,
    {
        let mut buf = [0u8; 4096];
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut acc = String::new();
            loop {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                acc.push_str(&String::from_utf8_lossy(&buf[..n]));
                if acc.contains(needle) {
                    break;
                }
            }
            acc
        })
        .await
        .unwrap_or_default()
    }

    async fn smtp_write(stream: &mut (impl AsyncWriteExt + Unpin), line: &str) {
        stream.write_all(line.as_bytes()).await.unwrap();
        stream.write_all(b"\r\n").await.unwrap();
    }

    #[tokio::test]
    async fn starttls_ehlo_advertises_starttls_before_tls() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let s = SmtpSession::new(
            Arc::new(chatmail_state::AppState::new(
                std::env::temp_dir(),
                pool.clone(),
            )),
            pool,
            SmtpSessionConfig {
                hostname: "mx.test".into(),
                primary_domain: "test".into(),
                local_domains: vec!["test".into()],
                jit_domain: None,
                credential_policy: CredentialPolicy::default(),
                require_auth: true,
                module: "submission",
                starttls_config: Some(loopback_tls_configs().0),
            },
        );
        let plain = s.format_ehlo(false);
        assert!(plain.contains("250-STARTTLS\r\n"));
        assert!(!plain.contains("AUTH PLAIN"));
        let tls = s.format_ehlo(true);
        assert!(!tls.contains("STARTTLS"));
        assert!(tls.contains("250-AUTH PLAIN\r\n"));
    }

    /// Inbound port 25: STARTTLS upgrade for federation clients (e.g. filtermail-transport).
    #[tokio::test]
    async fn inbound_starttls_upgrade_without_auth() {
        use rustls::pki_types::ServerName;
        use tokio_rustls::TlsConnector;

        let (tls_server, tls_client) = loopback_tls_configs();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: false,
            module: "smtp",
            starttls_config: Some(tls_server),
        };

        let std_listener = StdListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();
        let pool_bg = pool.clone();
        let ctx_bg = Arc::clone(&ctx);
        let cfg_bg = cfg.clone();
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut session = SmtpSession::new(ctx_bg, pool_bg, cfg_bg);
            let _ = session.handle_connection(stream).await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();

        let _ = read_smtp_until(&mut stream, "220 ").await;
        smtp_write(&mut stream, "EHLO client.test").await;
        let ehlo = read_smtp_until(&mut stream, "250 OK").await;
        assert!(ehlo.contains("STARTTLS"), "pre-TLS EHLO: {ehlo}");

        smtp_write(&mut stream, "STARTTLS").await;
        let ready = read_smtp_until(&mut stream, "Ready to start TLS").await;
        assert!(ready.contains("220 2.0.0"), "STARTTLS ready: {ready}");

        let connector = TlsConnector::from(tls_client);
        let server_name = ServerName::try_from("localhost").unwrap();
        let mut tls = connector.connect(server_name, stream).await.unwrap();

        smtp_write(&mut tls, "EHLO client.test").await;
        let ehlo_tls = read_smtp_until(&mut tls, "250 OK").await;
        assert!(!ehlo_tls.contains("STARTTLS"), "post-TLS EHLO: {ehlo_tls}");

        smtp_write(&mut tls, "MAIL FROM:<sender@other.test>").await;
        let mail_from = read_smtp_until(&mut tls, "250").await;
        assert!(mail_from.contains("250"), "MAIL FROM: {mail_from}");
    }

    /// RFC 3207 / 8314: cleartext EHLO offers STARTTLS; AUTH blocked until upgrade.
    #[tokio::test]
    async fn submission_starttls_upgrade_then_auth_allowed() {
        use rustls::pki_types::ServerName;
        use tokio_rustls::TlsConnector;

        let (tls_server, tls_client) = loopback_tls_configs();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: true,
            module: "submission",
            starttls_config: Some(tls_server),
        };

        let std_listener = StdListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();
        let pool_bg = pool.clone();
        let ctx_bg = Arc::clone(&ctx);
        let cfg_bg = cfg.clone();
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut session = SmtpSession::new(ctx_bg, pool_bg, cfg_bg);
            let _ = session.handle_connection(stream).await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();

        let banner = read_smtp_until(&mut stream, "220 ").await;
        assert!(banner.contains("220 mx.test"), "banner: {banner}");

        smtp_write(&mut stream, "EHLO client.test").await;
        let ehlo = read_smtp_until(&mut stream, "250 OK").await;
        assert!(ehlo.contains("STARTTLS"), "pre-TLS EHLO: {ehlo}");
        assert!(!ehlo.contains("AUTH PLAIN"), "pre-TLS EHLO: {ehlo}");

        smtp_write(&mut stream, "AUTH PLAIN").await;
        let auth_reject = read_smtp_until(&mut stream, "530 ").await;
        assert!(
            auth_reject.contains("Must issue a STARTTLS"),
            "auth reject: {auth_reject}"
        );

        smtp_write(&mut stream, "STARTTLS").await;
        let ready = read_smtp_until(&mut stream, "Ready to start TLS").await;
        assert!(ready.contains("220 2.0.0"), "STARTTLS ready: {ready}");

        let connector = TlsConnector::from(tls_client);
        let server_name = ServerName::try_from("localhost").unwrap();
        let mut tls = connector.connect(server_name, stream).await.unwrap();

        smtp_write(&mut tls, "EHLO client.test").await;
        let ehlo_tls = read_smtp_until(&mut tls, "250 OK").await;
        assert!(ehlo_tls.contains("AUTH PLAIN"), "post-TLS EHLO: {ehlo_tls}");
        assert!(!ehlo_tls.contains("STARTTLS"), "post-TLS EHLO: {ehlo_tls}");
    }

    /// RFC 8314: implicit TLS on :465 must emit 220 banner before client EHLO.
    #[tokio::test]
    async fn submission_implicit_tls_sends_banner_before_ehlo() {
        use rustls::pki_types::ServerName;
        use tokio_rustls::TlsAcceptor;
        use tokio_rustls::TlsConnector;

        let (tls_server, tls_client) = loopback_tls_configs();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: true,
            module: "submission",
            starttls_config: None,
        };

        let std_listener = StdListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();
        let acceptor = TlsAcceptor::from(Arc::clone(&tls_server));
        let pool_bg = pool.clone();
        let ctx_bg = Arc::clone(&ctx);
        let cfg_bg = cfg.clone();
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(stream).await.unwrap();
            let mut session = SmtpSession::new(ctx_bg, pool_bg, cfg_bg);
            let _ = session.handle_tls_connection(tls).await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let stream = TcpStream::connect(addr).await.unwrap();
        let connector = TlsConnector::from(tls_client);
        let server_name = ServerName::try_from("localhost").unwrap();
        let mut tls = connector.connect(server_name, stream).await.unwrap();

        let banner = read_smtp_until(&mut tls, "220 ").await;
        assert!(banner.contains("220 mx.test"), "banner: {banner}");

        smtp_write(&mut tls, "EHLO client.test").await;
        let ehlo = read_smtp_until(&mut tls, "250 OK").await;
        assert!(ehlo.contains("AUTH PLAIN"), "EHLO: {ehlo}");
        assert!(ehlo.contains("PIPELINING"), "EHLO: {ehlo}");
    }

    /// RFC 2920 PIPELINING: MAIL FROM + 25 RCPT TO + DATA sent in a single TCP write
    /// must return all 26 250 replies followed by 354 and deliver to every recipient.
    #[tokio::test]
    async fn submission_pipelining_batch_rcpt_delivers_all() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret123").unwrap();
        chatmail_db::passwords::create_user(&pool, "sender@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(tmp.path(), pool.clone()));
        ctx.auth.hydrate(&pool).await.unwrap();
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: true,
            module: "submission",
            starttls_config: None,
        };

        let std_listener = StdListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();
        let pool_bg = pool.clone();
        let ctx_bg = Arc::clone(&ctx);
        let cfg_bg = cfg.clone();
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut session = SmtpSession::new(ctx_bg, pool_bg, cfg_bg);
            let _ = session.handle_connection(stream).await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let banner = read_smtp_until(&mut stream, "220 ").await;
        assert!(banner.contains("220 "));

        smtp_write(&mut stream, "EHLO client.test").await;
        let ehlo = read_smtp_until(&mut stream, "250 OK").await;
        assert!(ehlo.contains("250-PIPELINING"), "EHLO: {ehlo}");

        let auth_b64 = base64::engine::general_purpose::STANDARD.encode("\0sender@test\0secret123");
        smtp_write(&mut stream, &format!("AUTH PLAIN {auth_b64}")).await;
        let auth_resp = read_smtp_until(&mut stream, "235 ").await;
        assert!(auth_resp.contains("235 "));

        // Pipeline MAIL FROM + 25 RCPT TO + DATA in ONE TCP write.
        let mut pipelined = String::from("MAIL FROM:<sender@test> SIZE=512\r\n");
        for i in 0..25 {
            pipelined.push_str(&format!("RCPT TO:<rcpt{i}@test>\r\n"));
        }
        pipelined.push_str("DATA\r\n");
        stream.write_all(pipelined.as_bytes()).await.unwrap();

        let pre_data = read_smtp_until(&mut stream, "354 ").await;
        let ok_count = pre_data.matches("250 ").count();
        assert_eq!(ok_count, 26, "expected 1 MAIL + 25 RCPT 250 OK: {pre_data}");

        stream.write_all(PGP_MIME_BODY).await.unwrap();
        stream.write_all(b".\r\n").await.unwrap();
        let data_resp = read_smtp_until(&mut stream, "250 ").await;
        assert!(data_resp.contains("250 2.0.0 OK"), "DATA resp: {data_resp}");

        for i in 0..25 {
            let msgs = chatmail_storage::list_mailbox_messages(
                &ctx.mailbox_store,
                &format!("rcpt{i}@test"),
                "INBOX",
            )
            .await
            .unwrap();
            assert_eq!(
                msgs.messages.len(),
                1,
                "recipient rcpt{i}@test should have 1 msg"
            );
        }
    }

    /// Large >256 KiB SMTP DATA uploads must spool to disk, pass streaming PGP validation,
    /// hard-link to all recipients with zero orphan staging files, and reject large plaintext.
    #[tokio::test]
    async fn submission_large_spooled_file_streams_and_cleans_up_staging() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret123").unwrap();
        chatmail_db::passwords::create_user(&pool, "sender@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(tmp.path(), pool.clone()));
        ctx.auth.hydrate(&pool).await.unwrap();
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: true,
            module: "submission",
            starttls_config: None,
        };

        let std_listener = StdListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();
        let pool_bg = pool.clone();
        let ctx_bg = Arc::clone(&ctx);
        let cfg_bg = cfg.clone();
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut session = SmtpSession::new(ctx_bg, pool_bg, cfg_bg);
            let _ = session.handle_connection(stream).await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let _ = read_smtp_until(&mut stream, "220 ").await;
        smtp_write(&mut stream, "EHLO client.test").await;
        let _ = read_smtp_until(&mut stream, "250 OK").await;
        let auth_b64 = base64::engine::general_purpose::STANDARD.encode("\0sender@test\0secret123");
        smtp_write(&mut stream, &format!("AUTH PLAIN {auth_b64}")).await;
        let _ = read_smtp_until(&mut stream, "235 ").await;

        // 1. Valid ~660 KiB PGP/MIME upload (>256 KiB spool threshold, >512 KiB streaming PGP gate).
        let big_b64 =
            "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB\r\n".repeat(10_000);
        let valid_msg = format!(
            "From: <sender@test>\r\nTo: <big0@test>\r\nSubject: vid\r\n\
Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"sb\"\r\n\r\n\
--sb\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
--sb\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n{big_b64}-----END PGP MESSAGE-----\r\n\
--sb--\r\n"
        );
        let mut cmd = format!("MAIL FROM:<sender@test> SIZE={}\r\n", valid_msg.len());
        for i in 0..8 {
            cmd.push_str(&format!("RCPT TO:<big{i}@test>\r\n"));
        }
        cmd.push_str("DATA\r\n");
        stream.write_all(cmd.as_bytes()).await.unwrap();
        let _ = read_smtp_until(&mut stream, "354 ").await;
        stream.write_all(valid_msg.as_bytes()).await.unwrap();
        stream.write_all(b".\r\n").await.unwrap();
        let ok_resp = read_smtp_until(&mut stream, "250 ").await;
        assert!(ok_resp.contains("250 2.0.0 OK"), "resp: {ok_resp}");

        for i in 0..8 {
            let listed = chatmail_storage::list_mailbox_messages(
                &ctx.mailbox_store,
                &format!("big{i}@test"),
                "INBOX",
            )
            .await
            .unwrap();
            assert_eq!(listed.messages.len(), 1);
            assert_eq!(listed.messages[0].size, valid_msg.len() as u64);
        }

        // 2. Unencrypted ~660 KiB upload must be rejected (523) and staging file cleaned up.
        let bad_msg = format!(
            "From: <sender@test>\r\nTo: <big0@test>\r\nContent-Type: text/plain\r\n\r\n{big_b64}"
        );
        let cmd2 = format!(
            "MAIL FROM:<sender@test> SIZE={}\r\nRCPT TO:<big0@test>\r\nDATA\r\n",
            bad_msg.len()
        );
        stream.write_all(cmd2.as_bytes()).await.unwrap();
        let _ = read_smtp_until(&mut stream, "354 ").await;
        stream.write_all(bad_msg.as_bytes()).await.unwrap();
        stream.write_all(b".\r\n").await.unwrap();
        let rej_resp = read_smtp_until(&mut stream, "523 ").await;
        assert!(
            rej_resp.contains("523 5.7.1 Encryption Needed"),
            "rej: {rej_resp}"
        );

        let stage_dir = tmp.path().join("blobs").join(".smtp_staging");
        let leftovers = std::fs::read_dir(&stage_dir)
            .map(|rd| rd.count())
            .unwrap_or(0);
        assert_eq!(leftovers, 0, "zero orphan staging files must remain");
    }

    fn tour_cfg(module: &'static str, require_auth: bool, tls: bool) -> SmtpSessionConfig {
        SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth,
            module,
            starttls_config: tls.then(|| loopback_tls_configs().0),
        }
    }

    async fn tour(cfg: SmtpSessionConfig, script: &[&str]) -> String {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let ctx = Arc::new(AppState::new(std::env::temp_dir(), pool.clone()));
        smtp_dialog(cfg, pool, ctx, script).await
    }

    #[tokio::test]
    async fn plaintext_commands_before_starttls() {
        let t = tour(
            tour_cfg("submission", true, true),
            &[
                "NOOP",
                "EHLO c.test",
                "AUTH PLAIN AGZvbwBiYXI=",
                "VRFY x",
                "",
                "QUIT",
            ],
        )
        .await;
        assert!(t.contains("250 2.0.0 OK"), "{t}");
        assert!(t.contains("250-STARTTLS"), "{t}");
        assert!(
            t.contains("530 5.7.0 Must issue a STARTTLS command first"),
            "{t}"
        );
        assert!(t.contains("502 5.5.1 Command not implemented"), "{t}");
        assert!(t.contains("221 2.0.0 Bye"), "{t}");
    }

    #[tokio::test]
    async fn command_order_and_unknown_commands() {
        let t = tour(
            tour_cfg("smtp", false, false),
            &[
                "MAIL FROM:<a@test>",
                "EHLO c.test",
                "STARTTLS",
                "NOOP",
                "XYZZY",
                "MAIL FROM:<a@test> SIZE=lots",
                "MAIL FROM:<a@test>",
                "QUIT",
            ],
        )
        .await;
        assert!(t.contains("503 5.5.1 EHLO first"), "{t}");
        assert!(t.contains("502 5.5.1 STARTTLS not available"), "{t}");
        assert!(t.contains("250 2.0.0 OK"), "{t}");
        assert!(t.contains("502 5.5.1 Command not implemented"), "{t}");
        assert!(t.contains("501 5.5.4 Bad SIZE"), "{t}");
        assert!(t.contains("221 2.0.0 Bye"), "{t}");
    }

    #[tokio::test]
    async fn bad_addresses_end_the_session() {
        let t = tour(
            tour_cfg("smtp", false, false),
            &["EHLO c.test", "MAIL <a@test>"],
        )
        .await;
        assert!(t.contains("501 5.5.4 Bad address"), "{t}");

        let t = tour(
            tour_cfg("smtp", false, false),
            &["EHLO c.test", "MAIL FROM:<a@test>", "RCPT <b@test>"],
        )
        .await;
        assert!(t.contains("501 5.5.4 Bad address"), "{t}");

        let t = tour(
            tour_cfg("submission", true, false),
            &["EHLO c.test", "AUTH PLAIN !!!notbase64"],
        )
        .await;
        assert!(!t.contains("235"), "{t}");
    }

    /// Pipelining 200 `RCPT TO` commands in a single TCP write exercises the buffered
    /// synchronous RCPT drain path and delivers to every recipient.
    #[tokio::test]
    async fn pipelined_200_rcpt_batch_delivers_all_recipients() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let hash = hash_password("secret123").unwrap();
        chatmail_db::passwords::create_user(&pool, "sender@test", &hash)
            .await
            .unwrap();
        let ctx = Arc::new(AppState::new(tmp.path(), pool.clone()));
        ctx.auth.hydrate(&pool).await.unwrap();
        let cfg = SmtpSessionConfig {
            hostname: "mx.test".into(),
            primary_domain: "test".into(),
            local_domains: vec!["test".into()],
            jit_domain: None,
            credential_policy: CredentialPolicy::default(),
            require_auth: true,
            module: "submission",
            starttls_config: None,
        };

        let std_listener = StdListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();
        let pool_bg = pool.clone();
        let ctx_bg = Arc::clone(&ctx);
        let cfg_bg = cfg.clone();
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut session = SmtpSession::new(ctx_bg, pool_bg, cfg_bg);
            let _ = session.handle_connection(stream).await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let _ = read_smtp_until(&mut stream, "220 ").await;
        smtp_write(&mut stream, "EHLO client.test").await;
        let _ = read_smtp_until(&mut stream, "250 OK").await;
        let auth_b64 = base64::engine::general_purpose::STANDARD.encode("\0sender@test\0secret123");
        smtp_write(&mut stream, &format!("AUTH PLAIN {auth_b64}")).await;
        let _ = read_smtp_until(&mut stream, "235 ").await;

        let msg = concat!(
            "From: <sender@test>\r\n",
            "Subject: grp200\r\n",
            "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"p200\"\r\n",
            "\r\n",
            "--p200\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n",
            "--p200\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\nAA==\r\n-----END PGP MESSAGE-----\r\n",
            "--p200--\r\n"
        );
        let mut pipeline = String::from("MAIL FROM:<sender@test>\r\n");
        for i in 0..200 {
            pipeline.push_str(&format!("RCPT TO:<p{i}@test>\r\n"));
        }
        pipeline.push_str("DATA\r\n");
        stream.write_all(pipeline.as_bytes()).await.unwrap();
        let pre_data = read_smtp_until(&mut stream, "354 ").await;
        let ok_count = pre_data.matches("250 2.1.5 OK").count();
        assert_eq!(
            ok_count, 200,
            "all 200 pipelined RCPTs must return 250 2.1.5 OK"
        );

        stream.write_all(msg.as_bytes()).await.unwrap();
        stream.write_all(b".\r\n").await.unwrap();
        let data_resp = read_smtp_until(&mut stream, "250 ").await;
        assert!(data_resp.contains("250 2.0.0 OK"), "DATA resp: {data_resp}");

        for i in [0, 99, 199] {
            let listed = chatmail_storage::list_mailbox_messages(
                &ctx.mailbox_store,
                &format!("p{i}@test"),
                "INBOX",
            )
            .await
            .unwrap();
            assert_eq!(listed.messages.len(), 1);
        }
    }
}
