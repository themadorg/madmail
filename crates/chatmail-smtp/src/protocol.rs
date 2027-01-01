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

//! SMTP DATA validation helpers (Madmail `submission.go` / TDD `02-smtp-server.md`).

use chatmail_auth::normalize_username;
use chatmail_state::policy::{FederationPolicyCache, PolicyMode};
use chatmail_types::{address_domain, address_is_local, ChatmailError, Result};

/// Extract a message header value (headers section only — never scans or UTF-8 validates body).
pub fn header_value(raw: &[u8], name: &str) -> Option<String> {
    let hdr_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n"))
        .unwrap_or(raw.len());
    let text = std::str::from_utf8(&raw[..hdr_end]).ok()?;
    let mut lines = text.lines().take_while(|line| !line.is_empty()).peekable();
    while let Some(line) = lines.next() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                // Unfold continuation lines (RFC 5322 2.2.3): a long or non-ASCII
                // display name puts the address on the next line.
                let mut value = v.trim().to_string();
                while let Some(next) = lines.next_if(|l| l.starts_with(char::is_whitespace)) {
                    value.push(' ');
                    value.push_str(next.trim());
                }
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// Parse `user@domain` from a mailbox header value.
pub fn parse_mailbox_addr(value: &str) -> String {
    let value = value.trim();
    if let Some(lt) = value.find('<') {
        if let Some(gt) = value[lt + 1..].find('>') {
            return value[lt + 1..lt + 1 + gt].trim().to_string();
        }
    }
    value
        .split_whitespace()
        .next()
        .unwrap_or(value)
        .trim_matches(|c| c == '"' || c == '\'')
        .to_string()
}

/// Domain part of an SMTP envelope address.
pub fn envelope_domain(addr: &str) -> Option<String> {
    let addr = addr.trim().trim_start_matches('<').trim_end_matches('>');
    addr.rsplit('@').next().map(|d| d.to_ascii_lowercase())
}

/// Submission: `MAIL FROM` must be the authenticated identity (TDD `02-smtp-server.md`,
/// Madmail `check.authorize_sender`).
///
/// Returns the normalized envelope address on success.
pub fn check_submission_mail_from_identity(auth_user: &str, mail_from: &str) -> Result<String> {
    let from = normalize_username(mail_from).map_err(|_| ChatmailError::unauthorized_sender())?;
    if !from.eq_ignore_ascii_case(auth_user) {
        return Err(ChatmailError::unauthorized_sender());
    }
    Ok(from)
}

/// Submission checks before PGP gate (TDD: From required, must match MAIL FROM).
///
/// When `auth_user` is provided, MIME `From` must also match that identity
/// (same rule as Madmail `authorize_sender` body check).
pub fn validate_submission_headers(
    raw: &[u8],
    mail_from: &str,
    auth_user: Option<&str>,
) -> Result<()> {
    let from_hdr = header_value(raw, "From")
        .ok_or_else(|| ChatmailError::protocol("Message does not contain a From header field"))?;
    let from_addr = parse_mailbox_addr(&from_hdr);
    // `user@1.2.3.4` and `user@[1.2.3.4]` are the same account; compare both normalized.
    let same = match (
        normalize_username(&from_addr),
        normalize_username(mail_from),
    ) {
        (Ok(header), Ok(envelope)) => header == envelope,
        _ => false,
    };
    if !same {
        return Err(ChatmailError::protocol(
            "From header does not match envelope sender",
        ));
    }
    if let Some(auth_user) = auth_user {
        check_submission_mail_from_identity(auth_user, &from_addr)?;
    }
    Ok(())
}

/// Outbound / submission: reject at RCPT when target domain is blocked (Madmail `remote.go`).
pub fn check_outbound_rcpt_federation(
    policy: &FederationPolicyCache,
    local_domains: &[String],
    rcpt: &str,
) -> Result<()> {
    if address_is_local(rcpt, local_domains) {
        return Ok(());
    }
    let domain = address_domain(rcpt).unwrap_or_default();
    if domain.is_empty() {
        return Ok(());
    }
    let mode = policy.global_mode();
    if policy.check_policy(&domain, mode) {
        Ok(())
    } else {
        Err(ChatmailError::FederationRejected(domain))
    }
}

/// Inbound (unauthenticated) port 25: non-local RCPT is open-relay-class.
///
/// When `allow_inbound_remote_rcpt` is false (default), only local-domain recipients
/// are accepted. Submission (`require_auth`) never calls this.
pub fn check_inbound_rcpt_local(
    rcpt: &str,
    local_domains: &[String],
    allow_inbound_remote_rcpt: bool,
) -> Result<()> {
    if allow_inbound_remote_rcpt || address_is_local(rcpt, local_domains) {
        return Ok(());
    }
    Err(ChatmailError::protocol("Relaying denied"))
}

/// Inbound port 25: federation policy on `MAIL FROM` domain (TDD `02-smtp-server.md`).
pub fn check_inbound_mail_from(
    mail_from: &str,
    policy: &chatmail_state::FederationPolicyCache,
    local_domains: &[String],
    mode: PolicyMode,
) -> Result<()> {
    let domain = envelope_domain(mail_from).unwrap_or_default();
    if domain.is_empty() {
        return Ok(());
    }
    if policy.allows_sender(&domain, local_domains, mode) {
        Ok(())
    } else {
        Err(ChatmailError::FederationRejected(domain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatmail_state::FederationPolicyCache;

    #[test]
    fn parses_from_angle_addr() {
        assert_eq!(parse_mailbox_addr("Alice <bob@test.org>"), "bob@test.org");
    }

    #[test]
    fn submission_from_must_match_envelope() {
        let raw = b"From: other@test.org\r\nTo: x@test.org\r\nContent-Type: text/plain\r\n\r\nx";
        let err = validate_submission_headers(raw, "sender@test.org", None).unwrap_err();
        assert!(matches!(err, ChatmailError::Protocol(_)));
    }

    #[test]
    fn submission_mail_from_must_match_auth_identity() {
        assert_eq!(
            check_submission_mail_from_identity("alice@test", "alice@test").unwrap(),
            "alice@test"
        );
        assert_eq!(
            check_submission_mail_from_identity("alice@test", "Alice@Test").unwrap(),
            "alice@test"
        );
        assert!(check_submission_mail_from_identity("alice@test", "bob@test").is_err());
        assert!(check_submission_mail_from_identity("alice@test", "alice@evil").is_err());
        assert!(check_submission_mail_from_identity("alice@test", "").is_err());
        assert!(check_submission_mail_from_identity("alice@test", "not-an-email").is_err());
    }

    #[test]
    fn submission_from_header_must_match_auth_when_provided() {
        let ok = b"From: Alice <alice@test>\r\nTo: x@test\r\nContent-Type: text/plain\r\n\r\nx";
        validate_submission_headers(ok, "alice@test", Some("alice@test")).unwrap();

        let forged = b"From: bob@test\r\nTo: x@test\r\nContent-Type: text/plain\r\n\r\nx";
        // Envelope already forged to match header — still fails auth identity.
        let err = validate_submission_headers(forged, "bob@test", Some("alice@test")).unwrap_err();
        assert!(
            err.is_unauthorized_sender(),
            "forged From must be UnauthorizedSender, got: {err:?}"
        );
    }

    #[test]
    fn submission_from_accepts_bare_ip_domain() {
        let raw = b"From: <alice@1.2.3.4>\r\nTo: x@test\r\n\r\nx";
        validate_submission_headers(raw, "alice@[1.2.3.4]", Some("alice@[1.2.3.4]")).unwrap();
        let other = b"From: <alice@1.2.3.5>\r\nTo: x@test\r\n\r\nx";
        assert!(
            validate_submission_headers(other, "alice@[1.2.3.4]", Some("alice@[1.2.3.4]")).is_err()
        );
    }

    #[test]
    fn submission_from_accepts_folded_header() {
        let raw = b"From: =?utf-8?q?A_long_name?=\r\n =?utf-8?q?_goes_on?=\r\n\t<alice@test>\r\nTo: x@test\r\n\r\nx";
        validate_submission_headers(raw, "alice@test", Some("alice@test")).unwrap();
        let forged = b"From: =?utf-8?q?A_long_name?=\r\n <bob@test>\r\nTo: <alice@test>\r\n\r\nx";
        assert!(validate_submission_headers(forged, "alice@test", Some("alice@test")).is_err());
    }

    #[test]
    fn submission_identity_errors_are_typed_not_protocol_string() {
        let err = check_submission_mail_from_identity("alice@test", "bob@test").unwrap_err();
        assert!(matches!(err, ChatmailError::UnauthorizedSender));
        assert!(!matches!(err, ChatmailError::Protocol(_)));
    }

    #[test]
    fn submission_identity_rejects_whitespace_only_and_angle_empty() {
        assert!(check_submission_mail_from_identity("alice@test", "   ").is_err());
        assert!(check_submission_mail_from_identity("alice@test", "<>").is_err());
    }

    #[test]
    fn submission_identity_accepts_normalized_equal() {
        let n =
            check_submission_mail_from_identity("user@example.org", "USER@Example.ORG").unwrap();
        assert_eq!(n, "user@example.org");
    }

    #[test]
    fn federation_rejects_blocked_domain() {
        let cache = FederationPolicyCache::new();
        cache.add_exception("evil.test");
        let err = check_inbound_mail_from(
            "sender@evil.test",
            &cache,
            &["local.test".into()],
            PolicyMode::Accept,
        )
        .unwrap_err();
        assert!(matches!(err, ChatmailError::FederationRejected(_)));
    }

    #[test]
    fn inbound_rcpt_local_only_by_default() {
        let local = vec!["test".into()];
        assert!(check_inbound_rcpt_local("a@test", &local, false).is_ok());
        assert!(check_inbound_rcpt_local("a@evil.example", &local, false).is_err());
        assert!(check_inbound_rcpt_local("a@evil.example", &local, true).is_ok());
        assert!(check_inbound_rcpt_local("a@[1.2.3.4]", &["1.2.3.4".into()], false).is_ok());
    }
}
