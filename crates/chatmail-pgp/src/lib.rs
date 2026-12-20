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

use std::io::{BufRead, BufReader};
use std::path::Path;

use chatmail_types::{ChatmailError, Result};
use mail_parser::{Message, MessageParser, MimeHeaders, PartType};

/// Files below this size are parsed in-memory via `mail_parser`; larger files use the
/// constant-memory (~64 KiB) streaming RFC 3156 / bounce validator.
const STREAM_VALIDATE_THRESHOLD: u64 = 512 * 1024;
/// Maximum bytes buffered for root headers or a single MIME part header block.
const MAX_HEADER_BLOCK_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Default)]
pub struct EnforceOptions {
    pub mail_from: String,
    pub recipients: Vec<String>,
}

/// PGP-only policy gate (Madmail `pgp_verify.EnforceEncryption`).
///
/// Accepts:
/// - Well-formed PGP/MIME (`multipart/encrypted` root with an
///   `application/pgp-encrypted` control part — not a raw substring anywhere)
/// - Secure-Join handshake MIME
/// - Allowed bounce reports (`mailer-daemon` + `multipart/report`)
///
/// Rejects unencrypted mail, including messages that only mention
/// `application/pgp-encrypted` in headers, body text, or MIME parameters.
pub fn enforce_encryption(raw: &[u8], opts: &EnforceOptions) -> Result<()> {
    // Fast zero-copy path for the 99.9% valid RFC 3156 `multipart/encrypted` case:
    // parses only the tiny header blocks (~1 KiB) instead of allocating a full MIME AST
    // across a 32–512 KiB encrypted group payload.
    if let Some(res) = fast_check_pgp_mime_slice(raw) {
        return res;
    }

    let Some(msg) = MessageParser::default().parse(raw) else {
        return Err(ChatmailError::EncryptionNeeded(
            "unparseable message".into(),
        ));
    };

    if is_allowed_bounce(&msg, &opts.mail_from) {
        return Ok(());
    }

    if is_valid_pgp_mime(&msg) {
        return Ok(());
    }

    // Declared as multipart/encrypted but missing the control part.
    if is_multipart_encrypted_root(&msg) {
        return Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        ));
    }

    if validate_secure_join_mime(&msg, raw) {
        return Ok(());
    }

    Err(ChatmailError::EncryptionNeeded(
        "Invalid Unencrypted Mail".into(),
    ))
}

/// Fast slice-based RFC 3156 `multipart/encrypted` validator.
///
/// Returns `Some(Ok(()))` for a strict two-part `application/pgp-encrypted` +
/// `application/octet-stream` message with no smuggled 3rd part, `Some(Err(..))` if the root
/// declares `multipart/encrypted` with invalid structure, or `None` to fall back to the full
/// `mail_parser` path (bounces, Secure-Join, non-encrypted rejection).
fn fast_check_pgp_mime_slice(raw: &[u8]) -> Option<Result<()>> {
    let (hdr_end, body_start) = find_header_body_split(raw)?;
    if hdr_end > MAX_HEADER_BLOCK_BYTES {
        return None;
    }
    let root_msg = MessageParser::default().parse(&raw[..body_start])?;
    if !is_multipart_encrypted_root(&root_msg) {
        return None;
    }
    let Some(boundary) = root_msg
        .content_type()
        .and_then(|ct| ct.attribute("boundary"))
        .map(str::trim)
        .filter(|b| !b.is_empty())
    else {
        return Some(Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        )));
    };

    let dash_boundary = format!("--{boundary}");
    let close_boundary = format!("--{boundary}--");
    let db = dash_boundary.as_bytes();
    let cb = close_boundary.as_bytes();

    let mut rest = &raw[body_start..];
    // 1. Scan preamble to Part 1 boundary.
    match scan_slice_to_boundary(&mut rest, db, cb) {
        BoundaryHit::Part => {}
        BoundaryHit::Close | BoundaryHit::Eof => {
            return Some(Err(ChatmailError::EncryptionNeeded(
                "invalid PGP/MIME structure".into(),
            )));
        }
    }

    // 2. Part 1 headers must be `application/pgp-encrypted`.
    let (p1_hdr_len, p1_body_start) = match find_header_body_split(rest) {
        Some(v) => v,
        None => {
            return Some(Err(ChatmailError::EncryptionNeeded(
                "invalid PGP/MIME structure".into(),
            )));
        }
    };
    if p1_hdr_len > 32 * 1024 {
        return None;
    }
    let part1_ok = MessageParser::default()
        .parse(&rest[..p1_body_start])
        .is_some_and(|m| m.is_content_type("application", "pgp-encrypted"));
    if !part1_ok {
        return Some(Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        )));
    }
    rest = &rest[p1_body_start..];

    // 3. Advance to Part 2 boundary.
    match scan_slice_to_boundary(&mut rest, db, cb) {
        BoundaryHit::Part => {}
        BoundaryHit::Close | BoundaryHit::Eof => {
            return Some(Err(ChatmailError::EncryptionNeeded(
                "invalid PGP/MIME structure".into(),
            )));
        }
    }

    // 4. Part 2 headers must be `application/octet-stream`.
    let (p2_hdr_len, p2_body_start) = match find_header_body_split(rest) {
        Some(v) => v,
        None => {
            return Some(Err(ChatmailError::EncryptionNeeded(
                "invalid PGP/MIME structure".into(),
            )));
        }
    };
    if p2_hdr_len > 32 * 1024 {
        return None;
    }
    let part2_ok = MessageParser::default()
        .parse(&rest[..p2_body_start])
        .is_some_and(|m| m.is_content_type("application", "octet-stream"));
    if !part2_ok {
        return Some(Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        )));
    }
    rest = &rest[p2_body_start..];

    // 5. Scan Part 2 body to closing boundary / EOF, rejecting any smuggled 3rd part.
    match scan_slice_to_boundary(&mut rest, db, cb) {
        BoundaryHit::Part => Some(Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        ))),
        BoundaryHit::Close | BoundaryHit::Eof => Some(Ok(())),
    }
}

/// Find `(header_end_exclusive, body_start)` at the first blank line (`\r\n\r\n` or `\n\n`).
fn find_header_body_split(raw: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0usize;
    let len = raw.len();
    while i < len {
        let b = raw[i];
        if b == b'\n' {
            if i == 0 || (i == 1 && raw[0] == b'\r') {
                return Some((0, i + 1));
            }
            if i + 1 < len && raw[i + 1] == b'\n' {
                return Some((i + 1, i + 2));
            }
            if i + 2 < len && raw[i + 1] == b'\r' && raw[i + 2] == b'\n' {
                return Some((i + 1, i + 3));
            }
        }
        i += 1;
    }
    None
}

/// Zero-allocation line-start boundary scanner over an in-memory slice.
fn scan_slice_to_boundary(
    rest: &mut &[u8],
    dash_boundary: &[u8],
    close_boundary: &[u8],
) -> BoundaryHit {
    let buf = *rest;
    let mut pos = 0usize;
    let len = buf.len();
    let min_len = dash_boundary.len();
    while pos < len {
        // Fast check line start before searching for newline.
        if len - pos >= min_len && buf[pos] == b'-' && buf[pos + 1] == b'-' {
            let line_end = buf[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|off| pos + off + 1)
                .unwrap_or(len);
            let trimmed = trim_trailing_lwsp(trim_crlf(&buf[pos..line_end]));
            if trimmed == close_boundary {
                *rest = &buf[line_end..];
                return BoundaryHit::Close;
            }
            if trimmed == dash_boundary {
                *rest = &buf[line_end..];
                return BoundaryHit::Part;
            }
            pos = line_end;
            continue;
        }
        match buf[pos..].iter().position(|&b| b == b'\n') {
            Some(off) => pos += off + 1,
            None => {
                *rest = &buf[len..];
                return BoundaryHit::Eof;
            }
        }
    }
    *rest = &buf[len..];
    BoundaryHit::Eof
}

/// Constant-memory (~64 KiB) streaming PGP-only policy gate for staged files on disk.
///
/// Enforces the exact same rules as [`enforce_encryption`] without buffering multi-megabyte
/// attachments in RAM:
/// - Files `<= 512 KiB` delegate directly to [`enforce_encryption`].
/// - Larger files parse only the root headers, verify allowed `mailer-daemon` `multipart/report`
///   bounces, or stream RFC 3156 `multipart/encrypted` boundaries across the full file to ensure
///   **exact** two-part structure (`application/pgp-encrypted` + `application/octet-stream`) with
///   no plaintext second part and no smuggled third part anywhere before EOF.
pub fn enforce_encryption_file(path: &Path, opts: &EnforceOptions) -> Result<()> {
    let meta = std::fs::metadata(path).map_err(ChatmailError::from)?;
    if meta.len() <= STREAM_VALIDATE_THRESHOLD {
        let raw = std::fs::read(path).map_err(ChatmailError::from)?;
        return enforce_encryption(&raw, opts);
    }

    let file = std::fs::File::open(path).map_err(ChatmailError::from)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut line_buf: Vec<u8> = Vec::with_capacity(512);

    // 1. Read root RFC 5322 headers up to the first blank line.
    let root_headers = read_header_block(&mut reader, &mut line_buf, MAX_HEADER_BLOCK_BYTES)?;
    let Some(root_msg) = MessageParser::default().parse(&root_headers) else {
        return Err(ChatmailError::EncryptionNeeded(
            "unparseable message".into(),
        ));
    };

    // Allowed bounce reports (mailer-daemon + multipart/report root).
    if is_allowed_bounce(&root_msg, &opts.mail_from) {
        return Ok(());
    }

    // Large non-multipart/encrypted messages can still be checked for Secure-Join prefix.
    if !is_multipart_encrypted_root(&root_msg) {
        let mut head_sample = root_headers;
        let mut body_head = vec![0u8; 4096];
        let n = std::io::Read::read(&mut reader, &mut body_head).map_err(ChatmailError::from)?;
        head_sample.extend_from_slice(&body_head[..n]);
        if let Some(sample_msg) = MessageParser::default().parse(&head_sample) {
            if validate_secure_join_mime(&sample_msg, &head_sample) {
                return Ok(());
            }
        }
        return Err(ChatmailError::EncryptionNeeded(
            "Invalid Unencrypted Mail".into(),
        ));
    }

    // 2. Extract exact MIME boundary parameter from root Content-Type.
    let Some(boundary) = root_msg
        .content_type()
        .and_then(|ct| ct.attribute("boundary"))
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(|b| b.to_string())
    else {
        return Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        ));
    };

    let dash_boundary = format!("--{boundary}").into_bytes();
    let close_boundary = format!("--{boundary}--").into_bytes();

    // 3. Scan preamble until the first `--boundary` (reject if closing or EOF first).
    match scan_to_boundary(&mut reader, &mut line_buf, &dash_boundary, &close_boundary)? {
        BoundaryHit::Part => {}
        BoundaryHit::Close | BoundaryHit::Eof => {
            return Err(ChatmailError::EncryptionNeeded(
                "invalid PGP/MIME structure".into(),
            ));
        }
    }

    // 4. Part 1: must be `application/pgp-encrypted`.
    let part1_headers = read_header_block(&mut reader, &mut line_buf, 32 * 1024)?;
    let part1_ok = MessageParser::default()
        .parse(&part1_headers)
        .is_some_and(|m| m.is_content_type("application", "pgp-encrypted"));
    if !part1_ok {
        return Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        ));
    }

    // Advance past Part 1 body to Part 2 boundary (reject lone control part).
    match scan_to_boundary(&mut reader, &mut line_buf, &dash_boundary, &close_boundary)? {
        BoundaryHit::Part => {}
        BoundaryHit::Close | BoundaryHit::Eof => {
            return Err(ChatmailError::EncryptionNeeded(
                "invalid PGP/MIME structure".into(),
            ));
        }
    }

    // 5. Part 2: must be `application/octet-stream`.
    let part2_headers = read_header_block(&mut reader, &mut line_buf, 32 * 1024)?;
    let part2_ok = MessageParser::default()
        .parse(&part2_headers)
        .is_some_and(|m| m.is_content_type("application", "octet-stream"));
    if !part2_ok {
        return Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        ));
    }

    // 6. Stream Part 2 body to EOF / closing boundary, rejecting any smuggled 3rd part.
    match scan_to_boundary(&mut reader, &mut line_buf, &dash_boundary, &close_boundary)? {
        BoundaryHit::Part => Err(ChatmailError::EncryptionNeeded(
            "invalid PGP/MIME structure".into(),
        )),
        BoundaryHit::Close | BoundaryHit::Eof => Ok(()),
    }
}

enum BoundaryHit {
    Part,
    Close,
    Eof,
}

fn read_header_block<R: BufRead>(
    reader: &mut R,
    line_buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(1024);
    loop {
        line_buf.clear();
        let n = reader
            .read_until(b'\n', line_buf)
            .map_err(ChatmailError::from)?;
        if n == 0 {
            break;
        }
        let trimmed = trim_crlf(line_buf);
        if out.len().saturating_add(line_buf.len()) > max_bytes {
            return Err(ChatmailError::EncryptionNeeded(
                "oversized MIME header block".into(),
            ));
        }
        out.extend_from_slice(line_buf);
        if trimmed.is_empty() {
            break;
        }
    }
    if !out.ends_with(b"\r\n\r\n") && !out.ends_with(b"\n\n") {
        out.extend_from_slice(b"\r\n");
    }
    Ok(out)
}

fn scan_to_boundary<R: BufRead>(
    reader: &mut R,
    line_buf: &mut Vec<u8>,
    dash_boundary: &[u8],
    close_boundary: &[u8],
) -> Result<BoundaryHit> {
    loop {
        line_buf.clear();
        let n = reader
            .read_until(b'\n', line_buf)
            .map_err(ChatmailError::from)?;
        if n == 0 {
            return Ok(BoundaryHit::Eof);
        }
        // Fast reject 99.9999% of base64 payload lines on first two bytes (`--`).
        if line_buf.len() < dash_boundary.len() || line_buf[0] != b'-' || line_buf[1] != b'-' {
            continue;
        }
        let trimmed = trim_trailing_lwsp(trim_crlf(line_buf));
        if trimmed == close_boundary {
            return Ok(BoundaryHit::Close);
        }
        if trimmed == dash_boundary {
            return Ok(BoundaryHit::Part);
        }
    }
}

fn trim_crlf(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn trim_trailing_lwsp(mut line: &[u8]) -> &[u8] {
    while let Some(&last) = line.last() {
        if last == b' ' || last == b'\t' {
            line = &line[..line.len() - 1];
        } else {
            break;
        }
    }
    line
}

/// Root Content-Type is `multipart/encrypted`.
fn is_multipart_encrypted_root(msg: &Message<'_>) -> bool {
    msg.is_content_type("multipart", "encrypted")
}

/// Real PGP/MIME (RFC 3156 section 4): the root is `multipart/encrypted` with
/// exactly two children, the `application/pgp-encrypted` control part and then
/// the `application/octet-stream` part carrying the encrypted data. Any other
/// shape (a plaintext second part, a lone control part, a control part nested
/// in an attached message) is rejected.
fn is_valid_pgp_mime(msg: &Message<'_>) -> bool {
    if !is_multipart_encrypted_root(msg) {
        return false;
    }
    let Some(PartType::Multipart(children)) = msg.parts.first().map(|root| &root.body) else {
        return false;
    };
    let [control, data] = children.as_slice() else {
        return false;
    };
    let part = |id: &u32| msg.parts.get(*id as usize);
    part(control).is_some_and(|p| p.is_content_type("application", "pgp-encrypted"))
        && part(data).is_some_and(|p| p.is_content_type("application", "octet-stream"))
}

/// Delta Chat Secure-Join handshake (Madmail `isSecureJoinHeader` + `streamValidateSecureJoinMIME`).
fn validate_secure_join_mime(msg: &Message<'_>, raw: &[u8]) -> bool {
    let step = secure_join_step(msg).or_else(|| secure_join_step_raw(raw));
    let Some(step) = step else {
        return false;
    };
    if !step.starts_with("vc-") && !step.starts_with("vg-") {
        return false;
    }

    // Require multipart/mixed (parsed Content-Type, or Content-Type header only —
    // not a bare body substring).
    let is_mixed = msg.is_content_type("multipart", "mixed")
        || std::str::from_utf8(raw)
            .map(header_content_type_is_multipart_mixed)
            .unwrap_or(false);
    if !is_mixed {
        return false;
    }

    secure_join_body_prefix(msg) || secure_join_body_raw(raw)
}

/// `Content-Type:` header (not body) is multipart/mixed.
fn header_content_type_is_multipart_mixed(text: &str) -> bool {
    let Some((headers, _)) = split_headers_body(text) else {
        return false;
    };
    let mut continued = String::new();
    for line in headers.lines() {
        if line.starts_with([' ', '\t']) {
            continued.push(' ');
            continued.push_str(line.trim());
            continue;
        }
        if !continued.is_empty() {
            if content_type_line_is_multipart_mixed(&continued) {
                return true;
            }
            continued.clear();
        }
        if line.to_ascii_lowercase().starts_with("content-type:") {
            continued = line.to_string();
        }
    }
    !continued.is_empty() && content_type_line_is_multipart_mixed(&continued)
}

fn content_type_line_is_multipart_mixed(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("content-type:").map(str::trim) else {
        return false;
    };
    rest.starts_with("multipart/mixed")
}

fn secure_join_step_raw(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let (headers, _) = split_headers_body(text)?;
    for line in headers.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("secure-join:") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn secure_join_body_raw(raw: &[u8]) -> bool {
    let text = match std::str::from_utf8(raw) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let (_, body) = match split_headers_body(text) {
        Some(x) => x,
        None => return false,
    };
    let head: String = body
        .chars()
        .take(128)
        .collect::<String>()
        .trim_start()
        .to_ascii_lowercase();
    head.contains("secure-join:")
}

fn split_headers_body(text: &str) -> Option<(&str, &str)> {
    text.find("\r\n\r\n")
        .map(|i| (&text[..i], &text[i + 4..]))
        .or_else(|| text.find("\n\n").map(|i| (&text[..i], &text[i + 2..])))
}

fn secure_join_step(msg: &Message<'_>) -> Option<String> {
    msg.headers()
        .iter()
        .find(|h| h.name().eq_ignore_ascii_case("Secure-Join"))
        .and_then(|h| h.value().as_text())
        .map(|s| s.trim().to_ascii_lowercase())
}

fn secure_join_body_prefix(msg: &Message<'_>) -> bool {
    for idx in 0..8 {
        let Some(text) = msg.body_text(idx) else {
            continue;
        };
        let head: String = text
            .chars()
            .take(64)
            .collect::<String>()
            .trim_start()
            .to_ascii_lowercase();
        if head.starts_with("secure-join:") {
            return true;
        }
    }
    false
}

/// Envelope sender is the null reverse-path that bounces use (RFC 5321 4.5.5),
/// or its local part is `mailer-daemon` (not merely containing it).
fn is_mailer_daemon(mail_from: &str) -> bool {
    let addr = mail_from
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    addr.is_empty() || addr.to_ascii_lowercase().starts_with("mailer-daemon@")
}

/// Bounce: mailer-daemon sender and a parsed `multipart/report` root. A raw
/// `multipart/report` substring in the body does not count.
fn is_allowed_bounce(msg: &Message<'_>, mail_from: &str) -> bool {
    if !is_mailer_daemon(mail_from) {
        return false;
    }
    msg.is_content_type("multipart", "report")
        || msg
            .content_type()
            .map(|c| {
                let t = c.ctype().to_ascii_lowercase();
                t.contains("multipart/report")
                    || (t == "multipart"
                        && c.subtype()
                            .is_some_and(|s| s.eq_ignore_ascii_case("report")))
            })
            .unwrap_or(false)
}

/// Build an unencrypted `vc-request` like relay-ping / Delta Chat Bob step 2.
#[cfg(test)]
pub fn build_vc_request_raw(from: &str, to: &str, invite_number: &str) -> String {
    let boundary = format!("securejoin-{}", invite_number);
    let domain = from.rsplit('@').next().unwrap_or("test");
    let msg_id = format!("<sj-{invite_number}@{domain}>");
    format!(
        "From: <{from}>\r\n\
To: <{to}>\r\n\
Date: Tue, 6 Jan 2026 08:20:47 +0000\r\n\
Message-ID: {msg_id}\r\n\
Subject: [...]\r\n\
Chat-Version: 1.0\r\n\
Secure-Join: vc-request\r\n\
Secure-Join-Invitenumber: {invite_number}\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\
\r\n\
--{boundary}\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
secure-join: vc-request\r\n\
\r\n\
--{boundary}--\r\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PGP_MIME: &[u8] = b"From: a@b.test\r\nTo: c@d.test\r\nContent-Type: multipart/encrypted; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n--b\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--b--\r\n";

    /// P4-UT01 / TDD §1 PGP reject plaintext
    #[test]
    fn p4_ut01_test_reject_plaintext() {
        let raw = b"From: a@b.test\r\nTo: c@d.test\r\nSubject: hi\r\nContent-Type: text/plain\r\n\r\nhello";
        assert!(matches!(
            enforce_encryption(raw, &EnforceOptions::default()),
            Err(ChatmailError::EncryptionNeeded(_))
        ));
    }

    /// P4-UT02 / TDD §1 PGP accept multipart/encrypted
    #[test]
    fn p4_ut02_test_accept_pgp_mime() {
        assert!(enforce_encryption(PGP_MIME, &EnforceOptions::default()).is_ok());
    }

    /// TDD 16-testing: Secure-Join multipart/mixed handshake bypasses encryption check.
    #[test]
    fn test_secure_join_vc_request_multipart_accepted() {
        let raw = build_vc_request_raw("bob@test", "alice@test", "invite-token-123");
        assert!(enforce_encryption(raw.as_bytes(), &EnforceOptions::default()).is_ok());
    }

    /// Header-only plaintext is not a valid Secure-Join MIME (Madmail parity).
    #[test]
    fn test_secure_join_header_only_plaintext_rejected() {
        let raw = b"From: a@b.test\r\nTo: c@d.test\r\nSecure-Join: vc-request\r\nContent-Type: text/plain\r\n\r\nsetup";
        assert!(enforce_encryption(raw, &EnforceOptions::default()).is_err());
    }

    /// multipart/mixed with wrong body line is rejected.
    #[test]
    fn test_secure_join_bad_body_rejected() {
        let raw = b"From: a@b.test\r\nTo: c@d.test\r\nSecure-Join: vc-request\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nnot-secure-join\r\n--b--\r\n";
        assert!(enforce_encryption(raw, &EnforceOptions::default()).is_err());
    }

    /// TDD 12-security: mailer-daemon multipart/report bounces allowed,
    /// also with the null reverse-path that bounces use (RFC 5321 4.5.5).
    #[test]
    fn test_mailer_daemon_bounce_allowed() {
        let raw = b"From: mailer-daemon@b.test\r\nTo: c@d.test\r\nContent-Type: multipart/report\r\n\r\nreport";
        for mail_from in ["mailer-daemon@b.test", ""] {
            let opts = EnforceOptions {
                mail_from: mail_from.into(),
                recipients: vec![],
            };
            assert!(enforce_encryption(raw, &opts).is_ok(), "{mail_from:?}");
        }
    }

    /// Invalid multipart/encrypted without pgp-encrypted part still fails when only ctype is set.
    #[test]
    fn test_multipart_encrypted_without_pgp_part_rejected() {
        let raw = b"From: a@b.test\r\nTo: c@d.test\r\nContent-Type: multipart/encrypted; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nnope\r\n--x--\r\n";
        assert!(enforce_encryption(raw, &EnforceOptions::default()).is_err());
    }

    // --- Substring-bypass regression (correct policy) ---
    //
    // Reject unencrypted mail when `application/pgp-encrypted` appears only in
    // headers, body text, MIME params, etc. Accept only real PGP/MIME, Secure-Join,
    // or bounce.

    const MARKER: &str = "application/pgp-encrypted";

    fn assert_encryption_needed(raw: &[u8], why: &str) {
        assert!(
            matches!(
                enforce_encryption(raw, &EnforceOptions::default()),
                Err(ChatmailError::EncryptionNeeded(_))
            ),
            "{why}"
        );
    }

    fn plain_with(extra_headers: &str, body: &str) -> Vec<u8> {
        format!(
            "From: a@b.test\r\nTo: c@d.test\r\n\
MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
{extra_headers}\
\r\n\
{body}"
        )
        .into_bytes()
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_body_only() {
        assert_encryption_needed(
            &plain_with("Subject: hi\r\n", &format!("not encrypted\r\n{MARKER}\r\n")),
            "marker only in body",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_subject_only() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: {MARKER} subject-only\r\n"),
                "plain body without token\r\n",
            ),
            "marker only in Subject",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_subject_and_body() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: {MARKER}\r\n"),
                &format!("hello\r\n{MARKER}\r\n"),
            ),
            "marker in subject+body",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_from_header() {
        let raw = format!(
            "From: \"{MARKER}\" <a@b.test>\r\nTo: c@d.test\r\n\
MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
Subject: hi\r\n\r\nplain body\r\n"
        );
        assert_encryption_needed(raw.as_bytes(), "marker only in From display-name");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_to_header() {
        let raw = format!(
            "From: a@b.test\r\nTo: \"{MARKER}\" <c@d.test>\r\n\
MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
Subject: hi\r\n\r\nplain body\r\n"
        );
        assert_encryption_needed(raw.as_bytes(), "marker only in To");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_reply_to() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nReply-To: {MARKER}@evil.test\r\n"),
                "plain\r\n",
            ),
            "marker only in Reply-To",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_message_id() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nMessage-ID: <{MARKER}@b.test>\r\n"),
                "plain\r\n",
            ),
            "marker only in Message-ID",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_user_agent() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nUser-Agent: FakeClient ({MARKER})\r\n"),
                "plain\r\n",
            ),
            "marker only in User-Agent",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_x_header() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nX-Bypass: {MARKER}\r\n"),
                "plain\r\n",
            ),
            "marker only in X-Bypass",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_as_content_type_name_param() {
        let raw = format!(
            "From: a@b.test\r\nTo: c@d.test\r\nSubject: hi\r\n\
Content-Type: text/plain; name=\"{MARKER}\"\r\n\r\nplain body\r\n"
        );
        assert_encryption_needed(raw.as_bytes(), "marker only as Content-Type name=");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_as_content_disposition_filename() {
        let raw = format!(
            "From: a@b.test\r\nTo: c@d.test\r\nSubject: hi\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: inline; filename=\"{MARKER}\"\r\n\r\nplain body\r\n"
        );
        assert_encryption_needed(raw.as_bytes(), "marker only as filename=");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_html_body() {
        let raw = format!(
            "From: a@b.test\r\nTo: c@d.test\r\nSubject: hi\r\n\
Content-Type: text/html; charset=utf-8\r\n\r\n\
<html><body><p>hello {MARKER}</p></body></html>\r\n"
        );
        assert_encryption_needed(raw.as_bytes(), "marker mid HTML body");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_mid_sentence_body() {
        assert_encryption_needed(
            &plain_with(
                "Subject: hi\r\n",
                &format!("please ignore: prefix {MARKER} suffix, still cleartext\r\n"),
            ),
            "marker mid-sentence in body",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_multipart_alternative() {
        let raw = format!(
            "From: a@b.test\r\nTo: c@d.test\r\nSubject: hi\r\n\
Content-Type: multipart/alternative; boundary=\"alt\"\r\n\r\n\
--alt\r\nContent-Type: text/plain\r\n\r\n{MARKER}\r\n\
--alt\r\nContent-Type: text/html\r\n\r\n<html>hi</html>\r\n\
--alt--\r\n"
        );
        assert_encryption_needed(raw.as_bytes(), "marker inside multipart/alternative");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_as_mime_boundary() {
        let raw = format!(
            "From: a@b.test\r\nTo: c@d.test\r\nSubject: hi\r\n\
Content-Type: multipart/mixed; boundary=\"{MARKER}\"\r\n\r\n\
--{MARKER}\r\nContent-Type: text/plain\r\n\r\nhello\r\n\
--{MARKER}--\r\n"
        );
        assert_encryption_needed(raw.as_bytes(), "marker used only as MIME boundary");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_comments_header() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nComments: {MARKER}\r\n"),
                "plain\r\n",
            ),
            "marker only in Comments",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_keywords_header() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nKeywords: foo, {MARKER}, bar\r\n"),
                "plain\r\n",
            ),
            "marker only in Keywords",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_references() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nReferences: <{MARKER}@b.test>\r\n"),
                "plain\r\n",
            ),
            "marker only in References",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_received() {
        assert_encryption_needed(
            &plain_with(
                &format!("Subject: hi\r\nReceived: from x ({MARKER}); date\r\n"),
                "plain\r\n",
            ),
            "marker only in Received",
        );
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_in_headerless_style_body() {
        // Still has minimal routing headers (SMTP always has them); no Content-Type.
        let raw = format!("From: a@b.test\r\nTo: c@d.test\r\nSubject: hi\r\n\r\n{MARKER}\r\n");
        assert_encryption_needed(raw.as_bytes(), "marker-only body without Content-Type");
    }

    #[test]
    fn test_reject_pgp_encrypted_marker_with_noise_prefix_suffix() {
        assert_encryption_needed(
            &plain_with("Subject: hi\r\n", &format!("XXX{MARKER}YYY\r\n")),
            "marker with surrounding noise in body",
        );
    }

    /// Control: near-miss strings without the exact marker must still reject (already does).
    #[test]
    fn test_reject_near_miss_without_exact_marker() {
        for body in [
            "application/pgp-signature\r\n",
            "application/pgp-keys\r\n",
            "multipart/encrypted\r\n",
            "pgp-encrypted\r\n",
            "application/pgp\r\n",
        ] {
            assert_encryption_needed(
                &plain_with("Subject: hi\r\n", body),
                &format!("near-miss body {body:?} must remain rejected"),
            );
        }
    }

    fn encrypted_with(parts: &str) -> Vec<u8> {
        format!(
            "From: a@b.test\r\nTo: c@d.test\r\n\
Content-Type: multipart/encrypted; protocol=\"{MARKER}\"; boundary=\"b\"\r\n\r\n{parts}--b--\r\n"
        )
        .into_bytes()
    }

    const CONTROL: &str = "--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n";

    #[test]
    fn test_reject_pgp_mime_with_plaintext_second_part() {
        let raw = encrypted_with(&format!(
            "{CONTROL}--b\r\nContent-Type: text/plain\r\n\r\ncleartext payload\r\n"
        ));
        assert_encryption_needed(&raw, "control part followed by plaintext");
    }

    #[test]
    fn test_reject_pgp_mime_with_control_part_only() {
        assert_encryption_needed(&encrypted_with(CONTROL), "lone control part");
    }

    #[test]
    fn test_reject_pgp_mime_with_extra_part() {
        let raw = encrypted_with(&format!(
            "{CONTROL}--b\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nsmuggled\r\n"
        ));
        assert_encryption_needed(&raw, "third part after the encrypted data");
    }

    #[test]
    fn test_reject_control_part_nested_in_attached_message() {
        let raw = format!(
            "From: a@b.test\r\nTo: c@d.test\r\n\
Content-Type: multipart/encrypted; boundary=\"o\"\r\n\r\n\
--o\r\nContent-Type: text/plain\r\n\r\ncleartext\r\n\
--o\r\nContent-Type: message/rfc822\r\n\r\n{}\r\n--o--\r\n",
            String::from_utf8(PGP_MIME.to_vec()).unwrap()
        );
        assert_encryption_needed(raw.as_bytes(), "control part only inside attached message");
    }

    #[test]
    fn test_reject_fake_bounce_with_report_in_body() {
        let raw = b"From: x@evil.test\r\nTo: c@d.test\r\nContent-Type: text/plain\r\n\r\nmultipart/report\r\n";
        for mail_from in ["mailer-daemon@evil.test", "not-mailer-daemon@evil.test"] {
            let opts = EnforceOptions {
                mail_from: mail_from.into(),
                recipients: vec![],
            };
            assert!(
                enforce_encryption(raw, &opts).is_err(),
                "plaintext with multipart/report in body from {mail_from}"
            );
        }
    }

    /// Control: real PGP/MIME still accepted (gate must not become total reject).
    #[test]
    fn test_still_accept_real_pgp_mime_after_flaw_cases() {
        assert!(enforce_encryption(PGP_MIME, &EnforceOptions::default()).is_ok());
    }

    #[test]
    fn streaming_file_validator_accepts_large_valid_pgp_mime_and_rejects_smuggled_parts() {
        let dir = std::env::temp_dir().join(format!("pgp-stream-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        // 1. Valid >512 KiB PGP/MIME file (exercises the streaming path, not in-memory fallback).
        let big_body =
            "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB\r\n".repeat(10_000); // ~660 KiB
        let valid_path = dir.join("valid.eml");
        let valid = format!(
            "From: a@b.test\r\nTo: c@d.test\r\n\
Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"bnd42\"\r\n\r\n\
--bnd42\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
--bnd42\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n{big_body}-----END PGP MESSAGE-----\r\n\
--bnd42--\r\n"
        );
        std::fs::write(&valid_path, &valid).unwrap();
        assert!(enforce_encryption_file(&valid_path, &EnforceOptions::default()).is_ok());

        // 2. Smuggled plaintext 3rd part appended after 660 KiB encrypted body must be REJECTED.
        let smuggled_path = dir.join("smuggled.eml");
        let smuggled = format!(
            "From: a@b.test\r\nTo: c@d.test\r\n\
Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"bnd42\"\r\n\r\n\
--bnd42\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
--bnd42\r\nContent-Type: application/octet-stream\r\n\r\n{big_body}\
--bnd42\r\nContent-Type: text/plain\r\n\r\nsmuggled plaintext\r\n\
--bnd42--\r\n"
        );
        std::fs::write(&smuggled_path, &smuggled).unwrap();
        assert!(matches!(
            enforce_encryption_file(&smuggled_path, &EnforceOptions::default()),
            Err(ChatmailError::EncryptionNeeded(_))
        ));

        // 3. Large plaintext file with marker in body must be REJECTED.
        let plain_path = dir.join("plain.eml");
        let plain = format!(
            "From: a@b.test\r\nTo: c@d.test\r\nContent-Type: text/plain\r\n\r\n{MARKER}\r\n{big_body}"
        );
        std::fs::write(&plain_path, &plain).unwrap();
        assert!(matches!(
            enforce_encryption_file(&plain_path, &EnforceOptions::default()),
            Err(ChatmailError::EncryptionNeeded(_))
        ));

        // 4. Large plaintext 2nd part in multipart/encrypted must be REJECTED.
        let bad2_path = dir.join("bad2.eml");
        let bad2 = format!(
            "From: a@b.test\r\nTo: c@d.test\r\n\
Content-Type: multipart/encrypted; boundary=\"bnd42\"\r\n\r\n\
--bnd42\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
--bnd42\r\nContent-Type: text/plain\r\n\r\n{big_body}--bnd42--\r\n"
        );
        std::fs::write(&bad2_path, &bad2).unwrap();
        assert!(matches!(
            enforce_encryption_file(&bad2_path, &EnforceOptions::default()),
            Err(ChatmailError::EncryptionNeeded(_))
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_input_is_unparseable() {
        let opts = EnforceOptions {
            mail_from: "a@example.org".into(),
            recipients: vec!["b@example.org".into()],
        };
        let err = enforce_encryption(b"", &opts).unwrap_err().to_string();
        assert!(
            err.contains("unparseable") || err.contains("Encryption"),
            "{err}"
        );
    }

    #[test]
    fn folded_content_type_header_is_read_as_one_line() {
        assert!(header_content_type_is_multipart_mixed(
            "Subject: x\r\nContent-Type: multipart/mixed;\r\n boundary=\"b\"\r\nX-Other: 1\r\n\r\nbody"
        ));
        assert!(header_content_type_is_multipart_mixed(
            "Content-Type:\r\n multipart/mixed; boundary=b\r\n\r\nbody"
        ));
        assert!(!header_content_type_is_multipart_mixed(
            "Content-Type: text/plain\r\n\r\nContent-Type: multipart/mixed"
        ));
        assert!(!header_content_type_is_multipart_mixed("no header break"));
    }
}
