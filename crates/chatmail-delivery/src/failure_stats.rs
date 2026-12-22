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
//! Counts final outbound failures per recipient domain and reason code (TDD 07-federation).

use std::collections::HashMap;

use chatmail_db::FederationFailureReason;
use tracing::warn;

use crate::dsn::FailureKind;
use crate::router::DeliveryContext;

/// Marker shared by every reason the outbound transport policy produces.
const TRANSPORT_POLICY_MARKER: &str = "blocked by outbound transport policy";
const FEDERATION_POLICY_REASON: &str = "Federation policy rejection";
const BAD_ADDRESS_REASON: &str = "bad rcpt address";

/// Map a final failure to its reason code.
///
/// An expiry or a `max_tries` give-up is classified by `kind`. A permanent failure is
/// classified from the reason text `transport::deliver_remote` produced: this server's
/// domain policy, the transport policy (also when a peer's 4xx was final only because
/// `smtp` is blocked, as TDD 07 treats it), an unparsable address, or else the peer.
pub fn classify(kind: FailureKind, reason: &str) -> FederationFailureReason {
    match kind {
        FailureKind::Expired => FederationFailureReason::Expired,
        FailureKind::GaveUp => FederationFailureReason::GaveUp,
        FailureKind::Permanent => {
            if reason == FEDERATION_POLICY_REASON {
                FederationFailureReason::FederationPolicy
            } else if reason == BAD_ADDRESS_REASON {
                FederationFailureReason::BadAddress
            } else if reason.contains(TRANSPORT_POLICY_MARKER) {
                FederationFailureReason::TransportPolicy
            } else {
                FederationFailureReason::RemoteRejected
            }
        }
    }
}

/// Recipient domain for counting, or `None` when the address has no domain.
fn rcpt_domain(rcpt: &str) -> Option<String> {
    let (_, domain) = rcpt.rsplit_once('@')?;
    let domain = domain.trim().trim_end_matches('.');
    (!domain.is_empty()).then(|| domain.to_ascii_lowercase())
}

/// Count one failure per recipient. A store error is logged and does not affect delivery.
pub async fn record(ctx: &DeliveryContext, rcpts: &[String], reason: &str, kind: FailureKind) {
    let code = classify(kind, reason);
    let mut per_domain: HashMap<String, i64> = HashMap::new();
    for rcpt in rcpts {
        let domain = rcpt_domain(rcpt).unwrap_or_else(|| "(none)".to_string());
        *per_domain.entry(domain).or_default() += 1;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    for (domain, count) in per_domain {
        if let Err(error) =
            chatmail_db::record_federation_failures(&ctx.pool, &domain, code, count, now).await
        {
            warn!(%domain, reason = code.as_str(), %error, "failed to count federation failure");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FederationFailureReason::*;

    #[test]
    fn classifies_by_kind_and_reason() {
        assert_eq!(classify(FailureKind::Expired, "anything"), Expired);
        assert_eq!(
            classify(FailureKind::GaveUp, "503 Service Unavailable"),
            GaveUp
        );
        assert_eq!(
            classify(FailureKind::Permanent, FEDERATION_POLICY_REASON),
            FederationPolicy
        );
        assert_eq!(
            classify(FailureKind::Permanent, BAD_ADDRESS_REASON),
            BadAddress
        );
        assert_eq!(
            classify(
                FailureKind::Permanent,
                &format!(
                    "{} (recipient domain x.test)",
                    chatmail_state::ALL_BLOCKED_REASON
                )
            ),
            TransportPolicy
        );
        assert_eq!(
            classify(
                FailureKind::Permanent,
                "404 Not Found; smtp blocked by outbound transport policy (recipient domain x.test)"
            ),
            TransportPolicy
        );
        assert_eq!(
            classify(FailureKind::Permanent, "https: 403 Forbidden"),
            RemoteRejected
        );
    }

    #[test]
    fn rcpt_domain_normalizes() {
        assert_eq!(rcpt_domain("a@Peer.Example."), Some("peer.example".into()));
        assert_eq!(rcpt_domain("a@[1.2.3.4]"), Some("[1.2.3.4]".into()));
        assert_eq!(rcpt_domain("nodomain"), None);
        assert_eq!(rcpt_domain("a@"), None);
    }
}
