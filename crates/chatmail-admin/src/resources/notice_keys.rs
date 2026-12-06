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

//! Discover recipient OpenPGP certificates for encrypted admin notices.

use std::path::{Path, PathBuf};

use chatmail_pgp::{
    cert_from_autocrypt_keydata, cert_from_public_key, cert_to_autocrypt_keydata,
    find_autocrypt_cert_in_headers, Cert,
};
use sha1::{Digest, Sha1};

use crate::AdminState;

const ZBASE32_ALPHABET: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";

/// Local-part SHA-1, z-base32 encoded (WKD `hu` label). 20-byte digest → 32 chars.
pub fn wkd_local_hash(local_part: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(local_part.to_ascii_lowercase().as_bytes());
    zbase32_encode(&hasher.finalize())
}

fn zbase32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut buffer: u64 = 0;
    let mut bits_left: u32 = 0;
    for &byte in data {
        buffer = (buffer << 8) | u64::from(byte);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            let idx = ((buffer >> bits_left) & 31) as usize;
            out.push(ZBASE32_ALPHABET[idx] as char);
        }
    }
    if bits_left > 0 {
        let idx = ((buffer << (5 - bits_left)) & 31) as usize;
        out.push(ZBASE32_ALPHABET[idx] as char);
    }
    out
}

/// Candidate WKD URLs for `addr` (advanced method, then direct method).
pub fn wkd_urls(addr: &str) -> Vec<String> {
    let Some((local, domain)) = addr.split_once('@') else {
        return Vec::new();
    };
    if local.is_empty() || domain.is_empty() {
        return Vec::new();
    }
    let hu = wkd_local_hash(local);
    let local_encoded = urlencoding_minimal(local);
    vec![
        format!("https://{domain}/.well-known/openpgpkey/hu/{hu}?l={local_encoded}"),
        format!(
            "https://openpgpkey.{domain}/.well-known/openpgpkey/{domain}/hu/{hu}?l={local_encoded}"
        ),
    ]
}

fn urlencoding_minimal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Resolve a recipient certificate from an explicit key, stored Autocrypt, WKD, or maildir harvest.
pub async fn resolve_recipient_cert(
    st: &AdminState,
    addr: &str,
    explicit_key: Option<&str>,
) -> Result<(Cert, &'static str), String> {
    if let Some(key) = explicit_key.map(str::trim).filter(|s| !s.is_empty()) {
        let cert = cert_from_public_key(key.as_bytes())
            .or_else(|_| cert_from_autocrypt_keydata(key))
            .map_err(|e| format!("recipient_key: {e}"))?;
        return Ok((cert, "recipient_key"));
    }

    if let Ok(Some(keydata)) = chatmail_db::get_autocrypt_keydata(&st.pool, addr).await {
        if let Ok(cert) = cert_from_autocrypt_keydata(&keydata) {
            return Ok((cert, "autocrypt_db"));
        }
    }

    if let Some(cert) = fetch_wkd_cert(addr).await {
        return Ok((cert, "wkd"));
    }

    if let Some(cert) = harvest_autocrypt_from_mail(st, addr).await {
        // Cache for the next notice so we do not re-scan maildir.
        if let Ok(keydata) = cert_to_autocrypt_keydata(&cert) {
            let _ = chatmail_db::upsert_autocrypt_peer(&st.pool, addr, &keydata).await;
        }
        return Ok((cert, "autocrypt"));
    }

    Err(format!(
        "no OpenPGP key for {addr} (tried recipient_key, stored Autocrypt, WKD, maildir). \
         Delta Chat on chatmail ignores plaintext notices; the user must send any message \
         once (so Autocrypt is stored), publish WKD, or pass recipient_key"
    ))
}

async fn fetch_wkd_cert(addr: &str) -> Option<Cert> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .user_agent("madmail-admin-notice/1")
        .build()
        .ok()?;
    for url in wkd_urls(addr) {
        let Ok(resp) = client.get(&url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(bytes) = resp.bytes().await else {
            continue;
        };
        if let Ok(cert) = cert_from_public_key(&bytes) {
            return Some(cert);
        }
    }
    None
}

/// Scan recent maildir messages for an Autocrypt header advertising `addr`.
async fn harvest_autocrypt_from_mail(st: &AdminState, addr: &str) -> Option<Cert> {
    let mail_root = st.app.mailbox_store.state_dir().join("mail");
    if !mail_root.is_dir() {
        return None;
    }

    let want = addr.trim().to_ascii_lowercase();
    let mut files: Vec<PathBuf> = Vec::new();
    collect_maildir_files(&mail_root, &mut files, 8000);

    files.sort_by_cached_key(|p| {
        std::cmp::Reverse(
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0),
        )
    });

    const MAX_SCAN: usize = 2500;
    for path in files.into_iter().take(MAX_SCAN) {
        let Ok(bytes) = tokio::fs::read(&path).await else {
            continue;
        };
        let head_len = bytes.len().min(64 * 1024);
        let Ok(text) = std::str::from_utf8(&bytes[..head_len]) else {
            continue;
        };
        let headers = match text.find("\r\n\r\n") {
            Some(i) => &text[..i],
            None => match text.find("\n\n") {
                Some(i) => &text[..i],
                None => text,
            },
        };
        if !headers.to_ascii_lowercase().contains("autocrypt:") {
            continue;
        }
        if let Some(cert) = find_autocrypt_cert_in_headers(headers, &want) {
            return Some(cert);
        }
    }
    None
}

fn collect_maildir_files(mail_root: &Path, out: &mut Vec<PathBuf>, budget: usize) {
    let Ok(users) = std::fs::read_dir(mail_root) else {
        return;
    };
    let mut user_dirs: Vec<PathBuf> = users
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    user_dirs.sort_by(|a, b| {
        let a_bot = a
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|s| s.starts_with("bot-"));
        let b_bot = b
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|s| s.starts_with("bot-"));
        match (a_bot, b_bot) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.cmp(b),
        }
    });

    for user_dir in user_dirs {
        if out.len() >= budget {
            return;
        }
        push_maildir_messages(&user_dir.join("Maildir"), out, budget);
        let folders = user_dir.join("folders");
        if folders.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&folders) {
                for entry in rd.flatten() {
                    if out.len() >= budget {
                        return;
                    }
                    push_maildir_messages(&entry.path().join("Maildir"), out, budget);
                }
            }
        }
    }
}

fn push_maildir_messages(maildir: &Path, out: &mut Vec<PathBuf>, budget: usize) {
    for sub in ["new", "cur"] {
        let dir = maildir.join(sub);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if out.len() >= budget {
                return;
            }
            let path = entry.path();
            if path.is_file() {
                out.push(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wkd_hash_is_32_char_zbase32() {
        let h = wkd_local_hash("Joe.Doe");
        assert_eq!(h.len(), 32);
        assert_eq!(h, wkd_local_hash("joe.doe"));
        assert!(h.chars().all(|c| ZBASE32_ALPHABET.contains(&(c as u8))));
        // Stable vector for joe.doe (SHA-1 → z-base32).
        assert_eq!(h, "iy9q119eutrkn8s1mk4r39qejnbu3n5q");
    }

    #[test]
    fn wkd_urls_include_advanced_and_direct() {
        let urls = wkd_urls("alice@example.org");
        assert_eq!(urls.len(), 2);
        assert!(urls[0].starts_with("https://example.org/.well-known/openpgpkey/hu/"));
        assert!(urls[1]
            .starts_with("https://openpgpkey.example.org/.well-known/openpgpkey/example.org/hu/"));
        assert!(urls[0].contains("?l=alice"));
    }
}
