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

use chatmail_db::{failure_domain, FederationFailureReason};
use tracing::warn;

use crate::router::DeliveryContext;

/// Reason code for a message whose retries ended: the peer's refusal when the last attempt
/// got one, else `ended` (`max_tries` reached or `max_delivery_time` passed).
pub fn unless_refused(refused: bool, ended: FederationFailureReason) -> FederationFailureReason {
    if refused {
        FederationFailureReason::RemoteRejected
    } else {
        ended
    }
}

/// Recipient domain for counting, or `None` when the address has no domain.
pub fn rcpt_domain(rcpt: &str) -> Option<String> {
    let (_, domain) = rcpt.rsplit_once('@')?;
    let domain = failure_domain(domain);
    (!domain.trim_matches(['[', ']']).is_empty()).then_some(domain)
}

/// Count one failure per recipient. A store error is logged and does not affect delivery.
pub async fn record(ctx: &DeliveryContext, rcpts: &[String], cause: FederationFailureReason) {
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
            chatmail_db::record_federation_failures(&ctx.pool, &domain, cause, count, now).await
        {
            warn!(%domain, reason = cause.as_str(), %error, "failed to count federation failure");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FederationFailureReason::*;

    #[test]
    fn a_refusal_wins_over_how_the_retries_ended() {
        assert_eq!(unless_refused(true, GaveUp), RemoteRejected);
        assert_eq!(unless_refused(true, Expired), RemoteRejected);
        assert_eq!(unless_refused(false, GaveUp), GaveUp);
        assert_eq!(unless_refused(false, Expired), Expired);
    }

    #[test]
    fn rcpt_domain_normalizes() {
        assert_eq!(rcpt_domain("a@Peer.Example."), Some("peer.example".into()));
        assert_eq!(rcpt_domain("a@[1.2.3.4]"), Some("[1.2.3.4]".into()));
        assert_eq!(rcpt_domain("a@1.2.3.4"), Some("[1.2.3.4]".into()));
        for none in ["nodomain", "a@", "a@.", "a@[]"] {
            assert_eq!(rcpt_domain(none), None, "{none}");
        }
    }
}
