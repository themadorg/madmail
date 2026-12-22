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

//! `chatmail federation` — Madmail `ctl/federation.go`.

use chatmail_config::cli::{FederationCommand, FederationTransportCommand};
use chatmail_config::Args;
use chatmail_db::{federation_policy_label, set_federation_policy_label, DbPool};
use chatmail_state::{
    domain_overrides_json, load_domain_overrides, load_transport_policy,
    normalize_transport_domain, parse_override_mode, parse_transport_mode, set_transport_mode,
    update_domain_transports, DomainTransportOverride, FederationPolicyCache,
    FederationSilentDismissCache, FederationTracker, TransportName, TransportPolicy,
};
use chatmail_types::{ChatmailError, Result};

use super::context::CtlContext;
use super::output::CtlOut;

pub async fn federation(args: &Args, cmd: &FederationCommand) -> Result<()> {
    let ctx = CtlContext::from_args(args)?;
    let pool = ctx.open_pool().await?;
    let cache = FederationPolicyCache::new();
    cache.hydrate(&pool).await?;
    let dismiss = FederationSilentDismissCache::new();
    dismiss.hydrate(&pool).await?;
    let out = CtlOut::from_args(args, "federation");

    match cmd {
        FederationCommand::Policy { policy } => {
            let p = policy.trim().to_ascii_uppercase();
            if p != "ACCEPT" && p != "REJECT" {
                return Err(ChatmailError::config("policy must be 'accept' or 'reject'"));
            }
            set_federation_policy_label(&pool, &p).await?;
            return out.done_msg(
                format!("Success: Global federation policy switched to {p}."),
                serde_json::json!({ "policy": p }),
                format!("Federation policy set to {p}"),
            );
        }
        FederationCommand::Block { domain } => {
            if domain.trim().is_empty() {
                return Err(ChatmailError::config("DOMAIN is required"));
            }
            let count = cache.add_rule_count(&pool, domain).await?;
            return out.done_msg(
                format!(
                    "Success: '{domain}' added to rules. Currently blocking {count} total domain(s)."
                ),
                serde_json::json!({ "domain": domain, "action": "block", "total": count }),
                format!("Added {domain} to federation rules"),
            );
        }
        FederationCommand::Allow { domain } => {
            if domain.trim().is_empty() {
                return Err(ChatmailError::config("DOMAIN is required"));
            }
            let count = cache.add_rule_count(&pool, domain).await?;
            return out.done_msg(
                format!(
                    "Success: '{domain}' added to rules. Currently trusting {count} total domain(s)."
                ),
                serde_json::json!({ "domain": domain, "action": "allow", "total": count }),
                format!("Added {domain} to federation rules"),
            );
        }
        FederationCommand::Remove { domain } => {
            if domain.trim().is_empty() {
                return Err(ChatmailError::config("DOMAIN is required"));
            }
            let remaining = cache.remove_rule_count(&pool, domain).await?;
            return out.done_msg(
                format!("Success: Removed '{domain}' from rules. {remaining} remaining."),
                serde_json::json!({ "domain": domain, "remaining": remaining }),
                format!("Removed {domain} from federation rules"),
            );
        }
        FederationCommand::Flush => {
            cache.flush_rules(&pool).await?;
            return out.done_msg(
                "WARNING: Configuration flushed. 0 custom domains remain in active list.",
                serde_json::json!({ "flushed": true, "total": 0 }),
                "Federation rules flushed",
            );
        }
        FederationCommand::List => {
            let policy = federation_policy_label(&pool).await?;
            let rules = cache.list_rules(&pool).await?;
            let action = rule_action(&policy);
            if out.is_json() {
                let rules_json: Vec<_> = rules
                    .into_iter()
                    .map(|(domain, _)| serde_json::json!({ "domain": domain, "action": action }))
                    .collect();
                return out.emit(serde_json::json!({
                    "policy": policy,
                    "rules": rules_json,
                }));
            }
            out.line("[ FEDERATION STATE ]");
            out.line(format!("Policy:   {policy}\n"));
            if rules.is_empty() {
                out.line("[ ACTIVE RULES ]");
                out.line("No exceptions configured.");
                out.line("---");
                out.line("Total: 0 exceptions.");
                return Ok(());
            }
            out.line("[ ACTIVE RULES ]");
            for (i, (domain, created_at)) in rules.iter().enumerate() {
                let date = format_created_at(*created_at);
                out.line(format!("{}. {domain}\t(Added: {date})", i + 1));
            }
            out.line("---");
            out.line(format!("Total: {} exceptions.", rules.len()));
        }
        FederationCommand::Dismiss { domain } => {
            if domain.trim().is_empty() {
                return Err(ChatmailError::config("DOMAIN is required"));
            }
            let count = dismiss.add_count(&pool, domain).await?;
            return out.done_msg(
                format!(
                    "Success: '{domain}' added to silent dismiss. Currently dismissing {count} domain(s)."
                ),
                serde_json::json!({ "domain": domain, "total": count }),
                format!("Added {domain} to silent dismiss"),
            );
        }
        FederationCommand::Undismiss { domain } => {
            if domain.trim().is_empty() {
                return Err(ChatmailError::config("DOMAIN is required"));
            }
            let remaining = dismiss.remove_count(&pool, domain).await?;
            return out.done_msg(
                format!("Success: Removed '{domain}' from silent dismiss. {remaining} remaining."),
                serde_json::json!({ "domain": domain, "remaining": remaining }),
                format!("Removed {domain} from silent dismiss"),
            );
        }
        FederationCommand::DismissList => {
            let rules = dismiss.list_rules(&pool).await?;
            if out.is_json() {
                let entries: Vec<_> = rules
                    .into_iter()
                    .map(|(domain, created_at)| {
                        serde_json::json!({ "domain": domain, "added": format_created_at(created_at) })
                    })
                    .collect();
                return out.emit(serde_json::json!({ "domains": entries, "total": entries.len() }));
            }
            out.line("[ SILENT DISMISS ]");
            if rules.is_empty() {
                out.line("No domains configured.");
                out.line("---");
                out.line("Total: 0 domains.");
                return Ok(());
            }
            for (i, (domain, created_at)) in rules.iter().enumerate() {
                let date = format_created_at(*created_at);
                out.line(format!("{}. {domain}\t(Added: {date})", i + 1));
            }
            out.line("---");
            out.line(format!("Total: {} domains.", rules.len()));
        }
        FederationCommand::DismissFlush => {
            dismiss.flush(&pool).await?;
            return out.done_msg(
                "WARNING: Silent dismiss list flushed. 0 domains remain.",
                serde_json::json!({ "flushed": true, "total": 0 }),
                "Silent dismiss list flushed",
            );
        }
        FederationCommand::Status => {
            let tracker = FederationTracker::new();
            tracker.hydrate(&pool).await?;
            let stats = tracker.snapshot();
            if out.is_json() {
                let entries: Vec<_> = stats
                    .into_iter()
                    .map(|s| {
                        serde_json::json!({
                            "domain": s.domain,
                            "successful_deliveries": s.successful_deliveries,
                            "queued_messages": s.queued_messages,
                            "failed_http": s.failed_http,
                            "failed_https": s.failed_https,
                            "failed_smtp": s.failed_smtp,
                        })
                    })
                    .collect();
                return out.emit(serde_json::json!({ "traffic": entries }));
            }
            if stats.is_empty() {
                out.line("[ TRAFFIC ANOMALIES ]");
                out.line("No federation traffic recorded.");
                return Ok(());
            }
            out.line("[ TRAFFIC ANOMALIES ]");
            for s in stats {
                let total_failed = s.failed_http + s.failed_https + s.failed_smtp;
                let mut success_info = format!("{} Delivered", s.successful_deliveries);
                let mut parts = Vec::new();
                if s.success_https > 0 {
                    parts.push(format!("{} HTTPS", s.success_https));
                }
                if s.success_http > 0 {
                    parts.push(format!("{} HTTP", s.success_http));
                }
                if s.success_smtp > 0 {
                    parts.push(format!("{} SMTP", s.success_smtp));
                }
                if !parts.is_empty() {
                    success_info.push_str(&format!(" ({})", parts.join(", ")));
                }
                let mut fail_info = String::new();
                if s.failed_https > 0 {
                    fail_info.push_str(&format!(" {} Failed (HTTPS)", s.failed_https));
                }
                if s.failed_http > 0 {
                    fail_info.push_str(&format!(" {} Failed (HTTP)", s.failed_http));
                }
                if s.failed_smtp > 0 {
                    fail_info.push_str(&format!(" {} Failed (SMTP)", s.failed_smtp));
                }
                if fail_info.is_empty() && total_failed == 0 {
                    fail_info = " 0 Failed".into();
                }
                out.line(format!(
                    "- {} : {} / {} pending /{}",
                    s.domain, success_info, s.queued_messages, fail_info
                ));
            }
        }
        FederationCommand::Transport { cmd } => {
            return transport_cmd(args, &pool, cmd.as_ref()).await;
        }
        FederationCommand::Failures { since, domain } => {
            return failures_cmd(args, &pool, since, domain.as_deref()).await;
        }
    }
    Ok(())
}

async fn transport_cmd(
    args: &Args,
    pool: &DbPool,
    cmd: Option<&FederationTransportCommand>,
) -> Result<()> {
    match cmd {
        None | Some(FederationTransportCommand::Status { domain: None }) => {
            let policy = load_transport_policy(pool).await?;
            let overrides = load_domain_overrides(pool).await?;
            let out = CtlOut::from_args(args, "federation transport status");
            if out.is_json() {
                return out.emit(serde_json::json!({
                    "https": policy.mode(TransportName::Https),
                    "http": policy.mode(TransportName::Http),
                    "smtp": policy.mode(TransportName::Smtp),
                    "overrides": domain_overrides_json(&overrides),
                }));
            }
            out.line("[ FEDERATION TRANSPORT ]");
            out.line(format!("HTTPS: {}", policy.mode(TransportName::Https)));
            out.line(format!("HTTP:  {}", policy.mode(TransportName::Http)));
            out.line(format!("SMTP:  {}", policy.mode(TransportName::Smtp)));
            write_override_lines(&out, &overrides);
            out.blank();
            out.line("Unset transports stay allowed. A domain with no override uses these modes.");
            out.line("Apply to a running server: madmail reload");
            Ok(())
        }
        Some(FederationTransportCommand::Status {
            domain: Some(domain),
        }) => {
            let domain = normalize_transport_domain(domain)?;
            let policy = load_transport_policy(pool).await?;
            let overrides = load_domain_overrides(pool).await?;
            let ov = overrides.get(&domain).cloned().unwrap_or_default();
            let effective = policy.apply(&ov);
            let out = CtlOut::from_args(args, "federation transport status");
            if out.is_json() {
                let mut override_body = serde_json::Map::new();
                for name in [
                    TransportName::Https,
                    TransportName::Http,
                    TransportName::Smtp,
                ] {
                    if let Some(allowed) = ov.get(name) {
                        override_body.insert(
                            name.as_str().into(),
                            serde_json::Value::String(TransportPolicy::label(allowed).into()),
                        );
                    }
                }
                return out.emit(serde_json::json!({
                    "domain": domain,
                    "https": effective.mode(TransportName::Https),
                    "http": effective.mode(TransportName::Http),
                    "smtp": effective.mode(TransportName::Smtp),
                    "override": override_body,
                }));
            }
            out.line("[ FEDERATION TRANSPORT ]");
            out.line(format!("Domain: {domain}"));
            for name in [
                TransportName::Https,
                TransportName::Http,
                TransportName::Smtp,
            ] {
                let source = if ov.get(name).is_some() {
                    "override"
                } else {
                    "inherit"
                };
                out.line(format!(
                    "{}: {} ({source})",
                    name.as_str().to_ascii_uppercase(),
                    effective.mode(name)
                ));
            }
            out.blank();
            out.line("A missing override inherits the global mode.");
            out.line("Apply to a running server: madmail reload");
            Ok(())
        }
        Some(FederationTransportCommand::Set {
            transport,
            mode,
            domain: None,
        }) => {
            if mode.trim().eq_ignore_ascii_case("inherit") {
                return Err(ChatmailError::config(
                    "inherit applies to one destination domain; pass --domain",
                ));
            }
            let name = TransportName::parse(transport)?;
            let allow = parse_transport_mode(mode)?;
            set_transport_mode(pool, name, allow).await?;
            let out = CtlOut::from_args(args, "federation transport set");
            let label = if allow { "allowed" } else { "blocked" };
            out.done_msg(
                format!(
                    "Success: outbound {} {label}. Apply to a running server: madmail reload",
                    name.as_str().to_ascii_uppercase()
                ),
                serde_json::json!({
                    "transport": name.as_str(),
                    "mode": if allow { "allow" } else { "block" },
                    "reload_required": true,
                }),
                format!("Outbound {} {label}", name.as_str().to_ascii_uppercase()),
            )
        }
        Some(FederationTransportCommand::Set {
            transport,
            mode,
            domain: Some(domain),
        }) => {
            let name = TransportName::parse(transport)?;
            let parsed = parse_override_mode(mode)?;
            let domain = update_domain_transports(pool, domain, &[(name, parsed)]).await?;
            let out = CtlOut::from_args(args, "federation transport set");
            let mode_label = match parsed {
                Some(true) => "allow",
                Some(false) => "block",
                None => "inherit",
            };
            let human = match parsed {
                Some(true) => format!(
                    "Success: outbound {} allowed for {domain}. Apply to a running server: madmail reload",
                    name.as_str().to_ascii_uppercase()
                ),
                Some(false) => format!(
                    "Success: outbound {} blocked for {domain}. Apply to a running server: madmail reload",
                    name.as_str().to_ascii_uppercase()
                ),
                None => format!(
                    "Success: outbound {} for {domain} inherits the global mode. Apply to a running server: madmail reload",
                    name.as_str().to_ascii_uppercase()
                ),
            };
            out.done_msg(
                human,
                serde_json::json!({
                    "transport": name.as_str(),
                    "mode": mode_label,
                    "domain": domain,
                    "reload_required": true,
                }),
                format!(
                    "Outbound {} {mode_label} for {domain}",
                    name.as_str().to_ascii_uppercase()
                ),
            )
        }
    }
}

fn write_override_lines(
    out: &CtlOut,
    overrides: &std::collections::BTreeMap<String, DomainTransportOverride>,
) {
    if overrides.is_empty() {
        return;
    }
    out.blank();
    out.line("Domain overrides:");
    for (domain, ov) in overrides {
        let mut parts = Vec::new();
        for name in [
            TransportName::Https,
            TransportName::Http,
            TransportName::Smtp,
        ] {
            if let Some(allowed) = ov.get(name) {
                parts.push(format!(
                    "{} {}",
                    name.as_str(),
                    TransportPolicy::label(allowed)
                ));
            }
        }
        out.line(format!("- {domain}: {}", parts.join(", ")));
    }
}

fn rule_action(policy: &str) -> &'static str {
    if policy.eq_ignore_ascii_case("REJECT") {
        "allow"
    } else {
        "block"
    }
}

fn format_created_at(ts: i64) -> String {
    let Ok(fmt) = time::format_description::parse("[year]-[month]-[day]") else {
        return "unknown".into();
    };
    time::OffsetDateTime::from_unix_timestamp(ts)
        .ok()
        .and_then(|dt| dt.format(&fmt).ok())
        .unwrap_or_else(|| "unknown".into())
}

/// Longest `failures --since` window: the bucket retention period.
const FAILURES_MAX_SECS: u64 = chatmail_db::FEDERATION_FAILURE_RETENTION_SECS as u64;

fn failures_window_secs(since: &str) -> Result<u64> {
    let secs = chatmail_config::parse_duration(since)
        .map_err(|_| {
            ChatmailError::config(format!(
                "invalid --since {since:?}: use a duration such as 1h, 24h or 7d"
            ))
        })?
        .as_secs();
    if secs == 0 || secs > FAILURES_MAX_SECS {
        return Err(ChatmailError::config(
            "--since must be more than 0 and at most 30d (failures are kept for 30 days)",
        ));
    }
    Ok(secs)
}

fn format_hour_utc(ts: i64) -> String {
    let Ok(fmt) = time::format_description::parse("[year]-[month]-[day] [hour]:00 UTC") else {
        return ts.to_string();
    };
    time::OffsetDateTime::from_unix_timestamp(ts)
        .ok()
        .and_then(|t| t.format(&fmt).ok())
        .unwrap_or_else(|| ts.to_string())
}

async fn failures_cmd(args: &Args, pool: &DbPool, since: &str, domain: Option<&str>) -> Result<()> {
    let out = CtlOut::from_args(args, "federation failures");
    let window = failures_window_secs(since)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let since_hour = chatmail_db::failure_hour(now - window as i64);
    let domain = domain.map(str::trim).filter(|d| !d.is_empty());
    let rows = chatmail_db::list_federation_failures(pool, since_hour, domain).await?;
    let total: i64 = rows.iter().map(|r| r.count).sum();
    if out.is_json() {
        let failures: Vec<_> = rows
            .iter()
            .map(|r| {
                serde_json::json!({
                    "domain": r.domain,
                    "reason": r.reason,
                    "count": r.count,
                    "last_hour": r.last_hour,
                })
            })
            .collect();
        return out.emit(serde_json::json!({
            "since": since_hour,
            "domain": domain,
            "failures": failures,
            "total": total,
        }));
    }
    out.line(format!(
        "[ FEDERATION DELIVERY FAILURES since {} ]",
        format_hour_utc(since_hour)
    ));
    if rows.is_empty() {
        out.line("No failed federation deliveries recorded.");
        return Ok(());
    }
    let dw = rows
        .iter()
        .map(|r| r.domain.len())
        .max()
        .unwrap_or(6)
        .max(6);
    out.line(format!(
        "{:<dw$}  {:<17}  {:>6}  LAST",
        "DOMAIN", "REASON", "COUNT"
    ));
    for r in &rows {
        out.line(format!(
            "{:<dw$}  {:<17}  {:>6}  {}",
            r.domain,
            r.reason,
            r.count,
            format_hour_utc(r.last_hour)
        ));
    }
    out.line(format!("Total: {total}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_window_accepts_up_to_retention() {
        assert_eq!(failures_window_secs("24h").unwrap(), 86_400);
        assert_eq!(failures_window_secs("30d").unwrap(), FAILURES_MAX_SECS);
        assert!(failures_window_secs("31d").is_err());
        assert!(failures_window_secs("0").is_err());
        assert!(failures_window_secs("soon").is_err());
    }

    #[test]
    fn hour_is_formatted_in_utc() {
        assert_eq!(format_hour_utc(1_800_000_000), "2027-01-15 08:00 UTC");
    }
}
