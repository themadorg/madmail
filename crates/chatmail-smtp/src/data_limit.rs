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

//! SMTP DATA size limits (streaming read, dot-stuffing).

use std::path::{Path, PathBuf};

use chatmail_types::{ChatmailError, Result};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufWriter};

/// Payloads larger than this threshold stream directly to an ephemeral spool file on disk
/// instead of growing multi-megabyte `Vec<u8>` buffers in RAM. Aligned with the 512 KiB
/// streaming PGP threshold so 256-512 KiB big-group messages stay in zero-copy `BodyCache`
/// without a redundant disk write + re-read round-trip.
pub const SMTP_SPOOL_THRESHOLD: u64 = 512 * 1024;
/// Maximum header prefix retained in RAM for spooled uploads (used for `From` validation).
const MAX_SPOOLED_HEADER_PREFIX: usize = 64 * 1024;

/// RAII handle for an ephemeral staged SMTP DATA file; automatically unlinks on drop
/// unless consumed by local delivery, guaranteeing zero orphan staging files on any error.
pub struct StagedSmtpFile {
    path: PathBuf,
    size: u64,
    header_prefix: Vec<u8>,
}

impl StagedSmtpFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn header_prefix(&self) -> &[u8] {
        &self.header_prefix
    }
}

impl Drop for StagedSmtpFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Incoming SMTP DATA payload: small messages stay in RAM; large attachments spool to disk.
pub enum SmtpPayload {
    InMemory(Vec<u8>),
    Staged(StagedSmtpFile),
}

/// RFC 5321 dot-stuffing: a leading `.` on a DATA line is removed.
pub fn unstuff_smtp_data_line(line: &str) -> &str {
    line.strip_prefix('.').unwrap_or(line)
}

/// Byte-slice variant of RFC 5321 dot-unstuffing.
pub fn unstuff_smtp_data_bytes(line: &[u8]) -> &[u8] {
    line.strip_prefix(b".").unwrap_or(line)
}

/// Bytes contributed by one DATA line (unstuffed payload + CRLF).
pub fn smtp_data_line_octets(line: &str) -> u64 {
    let n = unstuff_smtp_data_line(line).len();
    u64::try_from(n).unwrap_or(u64::MAX).saturating_add(2)
}

/// Optional `SIZE=` ESMTP parameter on `MAIL FROM`.
pub fn parse_smtp_size_parameter(line: &str) -> Result<Option<u64>> {
    let upper = line.to_ascii_uppercase();
    let Some(idx) = upper.find("SIZE=") else {
        return Ok(None);
    };
    let digits: String = line[idx + 5..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return Err(ChatmailError::protocol("bad SIZE parameter"));
    }
    digits
        .parse::<u64>()
        .map(Some)
        .map_err(|_| ChatmailError::protocol("SIZE out of range"))
}

/// Read SMTP DATA until a lone `.`, enforcing `max_bytes` on stored content.
///
/// If the limit is exceeded, remaining lines are drained but not stored.
pub async fn read_smtp_data_limited<R>(
    lines: &mut tokio::io::Lines<R>,
    max_bytes: u64,
) -> Result<Vec<u8>>
where
    R: AsyncBufRead + Unpin,
{
    let mut data = Vec::new();
    let mut over_limit = false;

    while let Some(line) = lines.next_line().await? {
        if line == "." {
            break;
        }
        if !over_limit {
            let add = smtp_data_line_octets(&line);
            if data.len() as u64 + add > max_bytes {
                over_limit = true;
            } else {
                let unstuffed = unstuff_smtp_data_line(&line);
                data.extend_from_slice(unstuffed.as_bytes());
                data.extend_from_slice(b"\r\n");
            }
        }
    }

    if over_limit {
        return Err(ChatmailError::message_too_large());
    }
    Ok(data)
}

/// Zero-allocation-per-line SMTP DATA reader directly on an `AsyncBufRead`.
///
/// Reuses one line buffer across all lines (eliminating ~2,500 heap `String` allocations
/// per 185 KB PGP/MIME media message), handles 8-bit clean payloads without UTF-8 checks,
/// and honors an optional `SIZE=` capacity hint (capped at 4 MiB).
pub async fn read_smtp_data_buffered<R>(
    reader: &mut R,
    max_bytes: u64,
    size_hint: Option<u64>,
) -> Result<Vec<u8>>
where
    R: AsyncBufRead + Unpin,
{
    let initial_cap = size_hint
        .map(|s| s.min(max_bytes).min(4 * 1024 * 1024) as usize)
        .unwrap_or(0);
    let mut data = Vec::with_capacity(initial_cap);
    let mut line_buf = Vec::with_capacity(256);
    let mut over_limit = false;

    loop {
        line_buf.clear();
        let n = reader.read_until(b'\n', &mut line_buf).await?;
        if n == 0 {
            break;
        }
        let mut line = line_buf.as_slice();
        if line.ends_with(b"\n") {
            line = &line[..line.len() - 1];
        }
        if line.ends_with(b"\r") {
            line = &line[..line.len() - 1];
        }
        if line == b"." {
            break;
        }
        if !over_limit {
            let unstuffed = unstuff_smtp_data_bytes(line);
            let add = u64::try_from(unstuffed.len())
                .unwrap_or(u64::MAX)
                .saturating_add(2);
            if data.len() as u64 + add > max_bytes {
                over_limit = true;
            } else {
                data.extend_from_slice(unstuffed);
                data.extend_from_slice(b"\r\n");
            }
        }
    }

    if over_limit {
        return Err(ChatmailError::message_too_large());
    }
    Ok(data)
}

/// Constant-memory SMTP DATA reader: keeps messages `<= SMTP_SPOOL_THRESHOLD` (512 KiB) in
/// memory for lowest latency, and seamlessly spills larger uploads directly to an ephemeral
/// staging file under `stage_dir` using a 64 KiB `BufWriter`.
///
/// Scans complete lines directly inside `reader.fill_buf()` to avoid per-line async poll
/// overhead and double-buffering on large base64 PGP payloads.
pub async fn read_smtp_data_spooled<R>(
    reader: &mut R,
    max_bytes: u64,
    size_hint: Option<u64>,
    stage_dir: &Path,
) -> Result<SmtpPayload>
where
    R: AsyncBufRead + Unpin,
{
    let start_spooled = size_hint.is_some_and(|s| s > SMTP_SPOOL_THRESHOLD);
    let initial_cap = if start_spooled {
        0
    } else {
        size_hint
            .map(|s| s.min(max_bytes).min(SMTP_SPOOL_THRESHOLD) as usize)
            .unwrap_or(0)
    };

    let mut in_mem: Vec<u8> = Vec::with_capacity(initial_cap);
    let mut header_prefix: Vec<u8> = Vec::new();
    let mut spooled_path: Option<PathBuf> = None;
    let mut spooled_writer: Option<BufWriter<tokio::fs::File>> = None;
    let mut total_bytes: u64 = 0;
    let mut over_limit = false;
    let mut line_buf = Vec::with_capacity(256);

    if start_spooled {
        tokio::fs::create_dir_all(stage_dir).await?;
        let p = stage_dir.join(format!("smtp-{}.tmp", uuid::Uuid::new_v4()));
        let f = tokio::fs::File::create(&p).await?;
        spooled_path = Some(p);
        spooled_writer = Some(BufWriter::with_capacity(64 * 1024, f));
    }

    let read_res: Result<()> = async {
        'outer: loop {
            // Fast path: process every complete line already sitting in `BufReader`'s buffer
            // with zero intermediate copy into `line_buf` and only one `consume()` per chunk.
            let mut consumed = 0usize;
            let mut done = false;
            let mut spill_needed = false;
            {
                let buf = reader.fill_buf().await?;
                if buf.is_empty() {
                    break 'outer;
                }
                if spooled_writer.is_none() && line_buf.is_empty() {
                    let mut pos = 0usize;
                    while let Some(rel_nl) = buf[pos..].iter().position(|&b| b == b'\n') {
                        let line_end = pos + rel_nl;
                        let mut line = &buf[pos..line_end];
                        if line.ends_with(b"\r") {
                            line = &line[..line.len() - 1];
                        }
                        pos = line_end + 1;
                        if line == b"." {
                            consumed = pos;
                            done = true;
                            break;
                        }
                        if over_limit {
                            consumed = pos;
                            continue;
                        }
                        let unstuffed = unstuff_smtp_data_bytes(line);
                        let add = u64::try_from(unstuffed.len())
                            .unwrap_or(u64::MAX)
                            .saturating_add(2);
                        if total_bytes.saturating_add(add) > max_bytes {
                            over_limit = true;
                            consumed = pos;
                            continue;
                        }
                        if total_bytes.saturating_add(add) > SMTP_SPOOL_THRESHOLD {
                            // Pause fast loop right before this line so we can spill async.
                            spill_needed = true;
                            break;
                        }
                        in_mem.extend_from_slice(unstuffed);
                        in_mem.extend_from_slice(b"\r\n");
                        total_bytes = total_bytes.saturating_add(add);
                        consumed = pos;
                    }
                    // If we consumed some lines and hit a partial tail line (not done/spill),
                    // save that partial tail into `line_buf` and consume the whole buffer so
                    // the next `fill_buf` refills cleanly.
                    if !done && !spill_needed && consumed > 0 && consumed < buf.len() {
                        line_buf.extend_from_slice(&buf[consumed..]);
                        consumed = buf.len();
                    }
                }
            }
            if consumed > 0 {
                reader.consume(consumed);
                if done {
                    break 'outer;
                }
                if !spill_needed {
                    continue 'outer;
                }
            }

            // Fallback / spooled / partial-line path: finish one line via `read_until`.
            let n = reader.read_until(b'\n', &mut line_buf).await?;
            if n == 0 && line_buf.is_empty() {
                break 'outer;
            }
            let mut line = line_buf.as_slice();
            if line.ends_with(b"\n") {
                line = &line[..line.len() - 1];
            }
            if line.ends_with(b"\r") {
                line = &line[..line.len() - 1];
            }
            if line == b"." {
                line_buf.clear();
                break 'outer;
            }
            if over_limit {
                line_buf.clear();
                if n == 0 {
                    break 'outer;
                }
                continue 'outer;
            }
            let unstuffed = unstuff_smtp_data_bytes(line);
            let add = u64::try_from(unstuffed.len())
                .unwrap_or(u64::MAX)
                .saturating_add(2);
            if total_bytes.saturating_add(add) > max_bytes {
                over_limit = true;
                line_buf.clear();
                if n == 0 {
                    break 'outer;
                }
                continue 'outer;
            }

            if spooled_writer.is_none() && total_bytes.saturating_add(add) > SMTP_SPOOL_THRESHOLD {
                // Spill existing in-memory bytes to an ephemeral staging file.
                tokio::fs::create_dir_all(stage_dir).await?;
                let p = stage_dir.join(format!("smtp-{}.tmp", uuid::Uuid::new_v4()));
                let f = tokio::fs::File::create(&p).await?;
                let mut w = BufWriter::with_capacity(64 * 1024, f);
                if !in_mem.is_empty() {
                    let keep = in_mem.len().min(MAX_SPOOLED_HEADER_PREFIX);
                    header_prefix.extend_from_slice(&in_mem[..keep]);
                    w.write_all(&in_mem).await?;
                    in_mem.clear();
                    in_mem.shrink_to_fit();
                }
                spooled_path = Some(p);
                spooled_writer = Some(w);
            }

            if let Some(w) = spooled_writer.as_mut() {
                if header_prefix.len() < MAX_SPOOLED_HEADER_PREFIX {
                    let rem = MAX_SPOOLED_HEADER_PREFIX - header_prefix.len();
                    let take = unstuffed.len().min(rem);
                    header_prefix.extend_from_slice(&unstuffed[..take]);
                    if header_prefix.len() + 2 <= MAX_SPOOLED_HEADER_PREFIX {
                        header_prefix.extend_from_slice(b"\r\n");
                    }
                }
                w.write_all(unstuffed).await?;
                w.write_all(b"\r\n").await?;
            } else {
                in_mem.extend_from_slice(unstuffed);
                in_mem.extend_from_slice(b"\r\n");
            }
            total_bytes = total_bytes.saturating_add(add);
            line_buf.clear();
            if n == 0 {
                break 'outer;
            }
        }
        Ok(())
    }
    .await;

    if let Err(e) = read_res {
        drop(spooled_writer);
        if let Some(p) = spooled_path {
            let _ = tokio::fs::remove_file(&p).await;
        }
        return Err(e);
    }

    if over_limit {
        drop(spooled_writer);
        if let Some(p) = spooled_path {
            let _ = tokio::fs::remove_file(&p).await;
        }
        return Err(ChatmailError::message_too_large());
    }

    if let (Some(path), Some(mut writer)) = (spooled_path, spooled_writer) {
        writer.flush().await?;
        drop(writer);
        Ok(SmtpPayload::Staged(StagedSmtpFile {
            path,
            size: total_bytes,
            header_prefix,
        }))
    } else {
        Ok(SmtpPayload::InMemory(in_mem))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatmail_types::ChatmailError;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[test]
    fn unstuff_strips_one_leading_dot() {
        assert_eq!(unstuff_smtp_data_line(".."), ".");
        assert_eq!(unstuff_smtp_data_line("hello"), "hello");
    }

    #[test]
    fn smtp_data_line_octets_includes_crlf() {
        assert_eq!(smtp_data_line_octets("ab"), 4);
        assert_eq!(smtp_data_line_octets(".."), 3);
    }

    #[test]
    fn parse_size_from_mail_from() {
        let s = parse_smtp_size_parameter("MAIL FROM:<a@test> SIZE=4096").unwrap();
        assert_eq!(s, Some(4096));
        assert_eq!(
            parse_smtp_size_parameter("MAIL FROM:<a@test>").unwrap(),
            None
        );
    }

    #[test]
    fn parse_size_is_case_insensitive() {
        assert_eq!(
            parse_smtp_size_parameter("MAIL FROM:<a@test> size=128").unwrap(),
            Some(128)
        );
    }

    #[test]
    fn parse_size_rejects_non_numeric() {
        assert!(parse_smtp_size_parameter("MAIL FROM:<a@test> SIZE=abc").is_err());
    }

    #[tokio::test]
    async fn read_smtp_data_limited_accepts_body_under_limit() {
        let input = "From: a@test\r\n\r\nbody\r\n.\r\n";
        let mut lines = BufReader::new(input.as_bytes()).lines();
        let body = read_smtp_data_limited(&mut lines, 64).await.unwrap();
        assert_eq!(body, b"From: a@test\r\n\r\nbody\r\n");
    }

    #[tokio::test]
    async fn read_smtp_data_limited_accepts_exactly_at_limit() {
        let input = "aaaa\r\n.\r\n";
        let mut lines = BufReader::new(input.as_bytes()).lines();
        assert_eq!(smtp_data_line_octets("aaaa"), 6);
        let body = read_smtp_data_limited(&mut lines, 6).await.unwrap();
        assert_eq!(body, b"aaaa\r\n");
    }

    #[tokio::test]
    async fn read_smtp_data_limited_rejects_when_second_line_exceeds() {
        let input = "aa\r\nbbbb\r\n.\r\n";
        let mut lines = BufReader::new(input.as_bytes()).lines();
        let err = read_smtp_data_limited(&mut lines, 8).await.unwrap_err();
        assert!(matches!(err, ChatmailError::MessageTooLarge));
    }

    #[tokio::test]
    async fn read_smtp_data_limited_does_not_store_lines_after_overflow() {
        let input = "aa\r\nbbbb\r\n.\r\n";
        let mut lines = BufReader::new(input.as_bytes()).lines();
        let _ = read_smtp_data_limited(&mut lines, 8).await.unwrap_err();
        assert!(
            lines.next_line().await.unwrap().is_none(),
            "reader should be drained through end-of-data marker"
        );
    }

    #[tokio::test]
    async fn read_smtp_data_limited_counts_unstuffed_dot_line() {
        let input = "..end\r\n.\r\n";
        let mut lines = BufReader::new(input.as_bytes()).lines();
        assert_eq!(smtp_data_line_octets("..end"), 6);
        let err = read_smtp_data_limited(&mut lines, 5).await.unwrap_err();
        assert!(matches!(err, ChatmailError::MessageTooLarge));
    }
}
