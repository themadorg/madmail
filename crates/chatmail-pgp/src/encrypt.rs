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

//! Encrypt RFC5322 payloads to PGP/MIME for Delta Chat-visible delivery.

use std::io::Write;

use base64::Engine;
use sequoia_openpgp::armor::{Kind, Writer as ArmorWriter};
use sequoia_openpgp::parse::Parse;
use sequoia_openpgp::policy::StandardPolicy;
use sequoia_openpgp::serialize::stream::{Encryptor, LiteralWriter, Message};
use sequoia_openpgp::types::KeyFlags;
use sequoia_openpgp::Cert;

/// Decode Autocrypt `keydata` (standard base64, possibly with spaces) to binary OpenPGP bytes.
pub fn autocrypt_keydata_to_bytes(keydata: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = keydata.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(cleaned.as_bytes())
        .map_err(|e| format!("invalid Autocrypt keydata base64: {e}"))
}

/// Parse an Autocrypt `keydata=` value (standard base64, possibly with spaces) into a [`Cert`].
pub fn cert_from_autocrypt_keydata(keydata: &str) -> Result<Cert, String> {
    let raw = autocrypt_keydata_to_bytes(keydata)?;
    Cert::from_bytes(&raw).map_err(|e| format!("invalid Autocrypt OpenPGP cert: {e}"))
}

/// Parse an armored or binary OpenPGP certificate.
pub fn cert_from_public_key(data: &[u8]) -> Result<Cert, String> {
    Cert::from_bytes(data).map_err(|e| format!("invalid OpenPGP public key: {e}"))
}

/// Extract `addr` + `keydata` from a (possibly folded) `Autocrypt:` header value body.
///
/// `header_body` is everything after `Autocrypt:` (folded whitespace already joined).
pub fn parse_autocrypt_header_body(header_body: &str) -> Option<(String, Cert)> {
    let mut addr = None;
    let mut keydata = None;
    for part in header_body.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => continue,
        };
        if k.eq_ignore_ascii_case("addr") {
            addr = Some(v.to_ascii_lowercase());
        } else if k.eq_ignore_ascii_case("keydata") {
            keydata = Some(v.to_string());
        }
    }
    let addr = addr?;
    let keydata = keydata?;
    let cert = cert_from_autocrypt_keydata(&keydata).ok()?;
    Some((addr, cert))
}

/// Scan RFC5322 header block (before the blank line) for Autocrypt headers matching `want_addr`.
pub fn find_autocrypt_cert_in_headers(headers: &str, want_addr: &str) -> Option<Cert> {
    let want = want_addr.trim().to_ascii_lowercase();
    for (addr, keydata) in collect_autocrypt_keydata(headers) {
        if addr == want {
            return cert_from_autocrypt_keydata(&keydata).ok();
        }
    }
    None
}

/// Collect every Autocrypt `(addr, keydata)` pair from a header block (folded headers joined).
pub fn collect_autocrypt_keydata(headers: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    let mut flush = |buf: &mut Option<String>| {
        if let Some(body) = buf.take() {
            if let Some((addr, keydata)) = autocrypt_addr_keydata(&body) {
                out.push((addr, keydata));
            }
        }
    };

    for line in headers.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(ref mut body) = current {
                body.push(' ');
                body.push_str(line.trim());
            }
            continue;
        }
        flush(&mut current);
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("autocrypt:") {
            let rest = line.split_once(':').map(|(_, v)| v).unwrap_or("").trim();
            current = Some(rest.to_string());
        }
    }
    flush(&mut current);
    out
}

fn autocrypt_addr_keydata(header_body: &str) -> Option<(String, String)> {
    let mut addr = None;
    let mut keydata = None;
    for part in header_body.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => continue,
        };
        if k.eq_ignore_ascii_case("addr") {
            addr = Some(v.to_ascii_lowercase());
        } else if k.eq_ignore_ascii_case("keydata") {
            keydata = Some(v.split_whitespace().collect::<String>());
        }
    }
    Some((addr?, keydata?))
}

/// Parse Autocrypt headers from a raw RFC5322 message and return `(addr, keydata)` pairs.
pub fn autocrypt_peers_from_raw(raw: &[u8]) -> Vec<(String, String)> {
    let Ok(text) = std::str::from_utf8(raw) else {
        return Vec::new();
    };
    let Some((headers, _)) = split_headers_body(text) else {
        return Vec::new();
    };
    collect_autocrypt_keydata(headers)
}

/// Split raw message into header block and body.
pub fn split_headers_body(raw: &str) -> Option<(&str, &str)> {
    raw.find("\r\n\r\n")
        .map(|i| (&raw[..i], &raw[i + 4..]))
        .or_else(|| raw.find("\n\n").map(|i| (&raw[..i], &raw[i + 2..])))
}

fn encrypt_bytes_to_cert(cert: &Cert, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let policy = StandardPolicy::new();
    let recipients: Vec<_> = cert
        .keys()
        .with_policy(&policy, None)
        .supported()
        .alive()
        .revoked(false)
        .key_flags(
            KeyFlags::empty()
                .set_transport_encryption()
                .set_storage_encryption(),
        )
        .collect();
    if recipients.is_empty() {
        return Err("certificate has no usable encryption key".into());
    }

    let mut binary = Vec::new();
    {
        let message = Message::new(&mut binary);
        let message = Encryptor::for_recipients(message, recipients)
            .build()
            .map_err(|e| format!("encryptor: {e}"))?;
        let mut message = LiteralWriter::new(message)
            .build()
            .map_err(|e| format!("literal writer: {e}"))?;
        message
            .write_all(plaintext)
            .map_err(|e| format!("write plaintext: {e}"))?;
        message
            .finalize()
            .map_err(|e| format!("finalize encrypt: {e}"))?;
    }

    let mut armored = Vec::new();
    {
        let mut w = ArmorWriter::new(&mut armored, Kind::Message)
            .map_err(|e| format!("armor writer: {e}"))?;
        w.write_all(&binary)
            .map_err(|e| format!("armor write: {e}"))?;
        w.finalize().map_err(|e| format!("armor finalize: {e}"))?;
    }
    Ok(armored)
}

/// Build a PGP/MIME (`multipart/encrypted`) message encrypting `inner_rfc822` to `cert`.
///
/// `envelope_headers` are cleartext outer headers (From/To/Subject/Date/Message-ID/Chat-Version/…).
/// They must not include Content-Type or MIME-Version; those are set here.
pub fn build_pgp_mime_message(
    envelope_headers: &str,
    inner_rfc822: &[u8],
    cert: &Cert,
) -> Result<Vec<u8>, String> {
    let armored = encrypt_bytes_to_cert(cert, inner_rfc822)?;
    let armored_text = String::from_utf8(armored)
        .map_err(|_| "encrypted payload was not valid UTF-8 armor".to_string())?;
    let boundary = format!("madmail-notice-{}", uuid::Uuid::new_v4());

    let mut out = String::new();
    let headers = envelope_headers.trim_end_matches(['\r', '\n']);
    out.push_str(headers);
    out.push_str("\r\n");
    out.push_str("MIME-Version: 1.0\r\n");
    out.push_str(&format!(
        "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"{boundary}\"\r\n"
    ));
    out.push_str("\r\n");
    out.push_str(&format!("--{boundary}\r\n"));
    out.push_str("Content-Type: application/pgp-encrypted\r\n");
    out.push_str("\r\n");
    out.push_str("Version: 1\r\n");
    out.push_str("\r\n");
    out.push_str(&format!("--{boundary}\r\n"));
    out.push_str("Content-Type: application/octet-stream\r\n");
    out.push_str("\r\n");
    out.push_str(&armored_text);
    if !armored_text.ends_with('\n') {
        out.push_str("\r\n");
    }
    out.push_str(&format!("--{boundary}--\r\n"));
    Ok(out.into_bytes())
}

/// Serialize a cert to binary OpenPGP packets.
pub fn cert_to_bytes(cert: &Cert) -> Result<Vec<u8>, String> {
    use sequoia_openpgp::serialize::Serialize;
    let mut buf = Vec::new();
    cert.serialize(&mut buf)
        .map_err(|e| format!("serialize cert: {e}"))?;
    Ok(buf)
}

/// Encode a cert as Autocrypt `keydata` (standard base64 of binary OpenPGP cert).
pub fn cert_to_autocrypt_keydata(cert: &Cert) -> Result<String, String> {
    let raw = cert_to_bytes(cert)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enforce_encryption;
    use crate::EnforceOptions;
    use sequoia_openpgp::cert::prelude::*;

    fn test_cert(uid: &str) -> Cert {
        CertBuilder::general_purpose(Some(uid))
            .generate()
            .expect("generate")
            .0
    }

    #[test]
    fn autocrypt_keydata_roundtrip() {
        let cert = test_cert("alice@example.org");
        let raw = cert_to_bytes(&cert).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        let parsed = cert_from_autocrypt_keydata(&b64).unwrap();
        assert_eq!(cert.fingerprint(), parsed.fingerprint());
    }

    #[test]
    fn parse_autocrypt_header_extracts_addr_and_key() {
        let cert = test_cert("bob@chat.example");
        let raw = cert_to_bytes(&cert).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        let body = format!("addr=bob@chat.example; prefer-encrypt=mutual; keydata={b64}");
        let (addr, parsed) = parse_autocrypt_header_body(&body).unwrap();
        assert_eq!(addr, "bob@chat.example");
        assert_eq!(parsed.fingerprint(), cert.fingerprint());
    }

    #[test]
    fn find_autocrypt_in_folded_headers() {
        let cert = test_cert("carol@example.org");
        let raw = cert_to_bytes(&cert).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        // Fold keydata across lines like real Autocrypt headers.
        let mut folded =
            String::from("Autocrypt: addr=carol@example.org; prefer-encrypt=mutual;\r\n keydata=");
        for (i, chunk) in b64.as_bytes().chunks(64).enumerate() {
            if i > 0 {
                folded.push_str("\r\n ");
            }
            folded.push_str(std::str::from_utf8(chunk).unwrap());
        }
        folded.push_str("\r\nFrom: carol@example.org\r\n");
        let found = find_autocrypt_cert_in_headers(&folded, "carol@example.org").unwrap();
        assert_eq!(found.fingerprint(), cert.fingerprint());
    }

    #[test]
    fn pgp_mime_passes_encryption_gate() {
        let cert = test_cert("dave@example.org");
        let inner = b"Content-Type: text/plain; charset=utf-8\r\n\r\nhello notice\r\n";
        let envelope = "\
From: Admin <admin@example.org>\r\n\
To: dave@example.org\r\n\
Subject: Maintenance\r\n\
Date: Sat, 5 Dec 2026 12:00:00 +0000\r\n\
Message-ID: <notice@example.org>\r\n\
Chat-Version: 1.0";
        let raw = build_pgp_mime_message(envelope, inner, &cert).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/encrypted"));
        assert!(text.contains("BEGIN PGP MESSAGE"));
        assert!(text.contains("Chat-Version: 1.0"));
        enforce_encryption(&raw, &EnforceOptions::default()).expect("pgp mime accepted");
    }
}
