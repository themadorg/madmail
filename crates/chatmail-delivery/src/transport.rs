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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chatmail_auth::normalize_username;
use chatmail_db::{BandwidthCategory, FederationFailureReason};
use chatmail_state::TransportPolicy;
use chatmail_types::is_ipv4_literal;
use reqwest::Client;
use tracing::debug;
use tracing::warn;

use crate::failure_stats::rcpt_domain;
use crate::federation_http::{federation_http_client, is_cleartext_redirect_blocked};
use crate::federation_smtp::SmtpAnswer;
use crate::queue::MAX_RCPTS_PER_DOMAIN_BATCH;
use crate::router::{DeliveryContext, OutboundJob};

#[derive(Debug)]
pub enum DeliveryOutcome {
    Success,
    Temporary {
        reason: String,
        /// The peer refused this attempt permanently (see [`refused_by_peer`]).
        refused: bool,
    },
    Permanent {
        reason: String,
        cause: FederationFailureReason,
    },
    /// Multi-chunk domain batch where some chunks succeeded and remaining recipients need retry.
    PartialTemporary {
        delivered_count: usize,
        failed_rcpts: Vec<String>,
        reason: String,
        /// The peer refused every remaining recipient permanently.
        refused: bool,
    },
    /// Multi-chunk domain batch where some chunks succeeded and remaining recipients failed permanently.
    PartialPermanent {
        delivered_count: usize,
        failed_rcpts: Vec<String>,
        reason: String,
        cause: FederationFailureReason,
    },
}

/// Where to deliver a federated message (after `dns_overrides` / endpoint cache lookup).
#[derive(Debug, Clone, PartialEq, Eq)]
enum FederationTarget {
    /// Full pull URL from endpoint rewrite (scheme + host + optional path).
    MxdelivUrl(String),
    /// Hostname or IP — use `https://{host}/mxdeliv` then `http://{host}/mxdeliv`.
    Host(String),
}

pub async fn deliver_remote(ctx: &DeliveryContext, job: &OutboundJob) -> DeliveryOutcome {
    let sent = Arc::new(AtomicU64::new(0));
    let outcome = deliver_remote_counted(ctx, job, &sent).await;
    // Charge the sender only if it is an account here: bounces have no sender, and relayed
    // mail can name any address.
    let sender = normalize_username(&job.mail_from)
        .ok()
        .filter(|user| ctx.state.auth.user_exists(user));
    ctx.state.bandwidth.record_out(
        sender.as_deref(),
        BandwidthCategory::Federation,
        sent.load(Ordering::Relaxed),
    );
    outcome
}

/// Adds message bytes to `sent` for every attempt that put them on the wire, so retries and
/// fallbacks count each time.
async fn deliver_remote_counted(
    ctx: &DeliveryContext,
    job: &OutboundJob,
    sent: &Arc<AtomicU64>,
) -> DeliveryOutcome {
    let domain = match job.rcpt_to.rsplit_once('@') {
        Some((_, d)) if rcpt_domain(&job.rcpt_to).is_some() => d.to_string(),
        _ => {
            return DeliveryOutcome::Permanent {
                reason: "bad rcpt address".into(),
                cause: FederationFailureReason::BadAddress,
            };
        }
    };

    // Outbound recipient-domain policy (ACCEPT blocklist / REJECT allowlist).
    let policy_mode = ctx.state.federation_policy.global_mode();
    if !ctx
        .state
        .federation_policy
        .check_policy(&domain, policy_mode)
    {
        return DeliveryOutcome::Permanent {
            reason: "Federation policy rejection".into(),
            cause: FederationFailureReason::FederationPolicy,
        };
    }

    // Transport policy blocks are permanent, like an MTA 5.7.x policy reject: the queue
    // drops the entry. Nothing was dialed here, so no per-transport stat is counted.
    let transports = ctx.state.federation_transport.effective(&domain);
    if !transports.any_allowed() {
        let reason = format!(
            "{} (recipient domain {domain})",
            chatmail_state::ALL_BLOCKED_REASON
        );
        warn!(rcpt = %job.rcpt_to, error = %reason, "federation: all transports blocked");
        return DeliveryOutcome::Permanent {
            reason,
            cause: FederationFailureReason::TransportPolicy,
        };
    }

    ctx.state.federation_tracker.increment_queue(&domain);

    // Sign DKIM ONCE for the entire domain batch (1 RSA-2048 signature per domain instead of
    // one per recipient or per wire chunk).
    let signed = std::sync::Arc::new(federated_rfc822(ctx, job).await);

    let target = resolve_federation_target(ctx, &domain).await;
    let client = federation_http_client(transports.http);
    // HELO/EHLO must identify *this* server, not the remote MX host.
    let helo = helo_name_for(ctx);

    let all_rcpts: Vec<String> = job.recipients().into_iter().map(str::to_string).collect();
    if all_rcpts.len() <= MAX_RCPTS_PER_DOMAIN_BATCH {
        return deliver_domain_chunk(
            ctx,
            &domain,
            &target,
            client,
            &helo,
            transports,
            &job.mail_from,
            &all_rcpts,
            &signed,
            sent,
        )
        .await;
    }

    // Large federated group on one peer domain (>64 recipients): split into wire-safe chunks
    // (<= 64 X-Mail-To headers each, safely under hyper's default 100-header cap and RFC 5321's
    // 100-rcpt minimum) and dispatch chunks concurrently over the pooled HTTP keep-alive client
    // sharing the single DKIM-signed payload.
    let mut join_set = tokio::task::JoinSet::new();
    for chunk in all_rcpts.chunks(MAX_RCPTS_PER_DOMAIN_BATCH) {
        let chunk_rcpts = chunk.to_vec();
        let mail_from = job.mail_from.clone();
        let data = std::sync::Arc::clone(&signed);
        let target_c = target.clone();
        let client_c = client.clone();
        let sent_c = Arc::clone(sent);
        join_set.spawn(async move {
            let http_res = match &target_c {
                FederationTarget::MxdelivUrl(url) => {
                    try_mxdeliv_url(
                        &client_c,
                        url,
                        &mail_from,
                        &chunk_rcpts,
                        &data,
                        transports,
                        &sent_c,
                    )
                    .await
                }
                FederationTarget::Host(host) => {
                    try_mxdeliv_host(
                        &client_c,
                        host,
                        &mail_from,
                        &chunk_rcpts,
                        &data,
                        transports,
                        &sent_c,
                    )
                    .await
                }
            };
            (chunk_rcpts, http_res)
        });
    }

    let mut delivered_count = 0usize;
    let mut failed_chunks: Vec<(Vec<String>, PostError)> = Vec::new();
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((chunk_rcpts, Ok(method))) => {
                delivered_count += chunk_rcpts.len();
                record_success(ctx, &domain, method);
            }
            Ok((chunk_rcpts, Err(e))) => {
                failed_chunks.push((chunk_rcpts, e));
            }
            Err(e) => {
                failed_chunks.push((
                    Vec::new(),
                    PostError {
                        reason: format!("mxdeliv task join error: {e}"),
                        permanent: false,
                        refused: false,
                        scheme: "HTTP",
                    },
                ));
            }
        }
    }

    if failed_chunks.is_empty() {
        return DeliveryOutcome::Success;
    }

    // Try SMTP fallback for any chunks that failed HTTP, when SMTP is allowed.
    let mut still_failed_rcpts: Vec<String> = Vec::new();
    let mut last_reason = String::new();
    let mut all_permanent = true;
    let mut all_refused = true;

    if !transports.smtp {
        for (rcpts, err) in failed_chunks {
            record_failure(ctx, &domain, err.scheme);
            all_permanent &= err.permanent;
            all_refused &= err.refused;
            last_reason = format!(
                "{}; smtp blocked by outbound transport policy (recipient domain {domain})",
                err.reason
            );
            still_failed_rcpts.extend(rcpts);
        }
        return if delivered_count > 0 {
            if all_permanent {
                DeliveryOutcome::PartialPermanent {
                    delivered_count,
                    failed_rcpts: still_failed_rcpts,
                    reason: last_reason,
                    cause: smtp_blocked_cause(all_refused),
                }
            } else {
                DeliveryOutcome::PartialTemporary {
                    delivered_count,
                    failed_rcpts: still_failed_rcpts,
                    reason: last_reason,
                    refused: all_refused,
                }
            }
        } else if all_permanent {
            DeliveryOutcome::Permanent {
                reason: last_reason,
                cause: smtp_blocked_cause(all_refused),
            }
        } else {
            DeliveryOutcome::Temporary {
                reason: last_reason,
                refused: all_refused,
            }
        };
    }

    let smtp_host = match &target {
        FederationTarget::Host(h) => h.clone(),
        FederationTarget::MxdelivUrl(url) => {
            host_from_mxdeliv_url(url).unwrap_or_else(|| domain.clone())
        }
    };
    for (rcpts, http_err) in failed_chunks {
        if rcpts.is_empty() {
            last_reason = http_err.reason;
            continue;
        }
        let chunk_job = OutboundJob {
            mail_from: job.mail_from.clone(),
            rcpt_to: rcpts[0].clone(),
            rcpt_tos: if rcpts.len() > 1 {
                rcpts.clone()
            } else {
                Vec::new()
            },
            data: (*signed).clone(),
        };
        match crate::federation_smtp::deliver(&smtp_host, &chunk_job, &helo, sent).await {
            Ok(()) => {
                delivered_count += rcpts.len();
                record_success(ctx, &domain, "SMTP");
            }
            Err(e) => {
                record_failure(ctx, &domain, "SMTP");
                all_refused &= refused_by_peer(http_err.refused, e.answer);
                last_reason = format!("federation failed (http: {}; smtp: {e})", http_err.reason);
                still_failed_rcpts.extend(rcpts);
            }
        }
    }

    if still_failed_rcpts.is_empty() {
        DeliveryOutcome::Success
    } else if delivered_count > 0 {
        DeliveryOutcome::PartialTemporary {
            delivered_count,
            failed_rcpts: still_failed_rcpts,
            reason: last_reason,
            refused: all_refused,
        }
    } else {
        DeliveryOutcome::Temporary {
            reason: last_reason,
            refused: all_refused,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn deliver_domain_chunk(
    ctx: &DeliveryContext,
    domain: &str,
    target: &FederationTarget,
    client: &Client,
    helo: &str,
    transports: TransportPolicy,
    mail_from: &str,
    rcpts: &[String],
    signed: &[u8],
    sent: &AtomicU64,
) -> DeliveryOutcome {
    let first_rcpt = rcpts.first().map(String::as_str).unwrap_or("");
    let http_error = match target {
        FederationTarget::MxdelivUrl(url) => {
            debug!(%url, rcpt = %first_rcpt, "federation: endpoint rewrite URL");
            match try_mxdeliv_url(client, url, mail_from, rcpts, signed, transports, sent).await {
                Ok(method) => {
                    record_success(ctx, domain, method);
                    return DeliveryOutcome::Success;
                }
                Err(e) => e,
            }
        }
        FederationTarget::Host(host) => {
            debug!(%host, rcpt = %first_rcpt, "federation: resolved host");
            match try_mxdeliv_host(client, host, mail_from, rcpts, signed, transports, sent).await {
                Ok(method) => {
                    record_success(ctx, domain, method);
                    return DeliveryOutcome::Success;
                }
                Err(e) => e,
            }
        }
    };

    if !transports.smtp {
        record_failure(ctx, domain, http_error.scheme);
        let reason = format!(
            "{}; smtp blocked by outbound transport policy (recipient domain {domain})",
            http_error.reason
        );
        warn!(
            rcpt = %first_rcpt,
            permanent = http_error.permanent,
            error = %reason,
            "federation: SMTP blocked by transport policy"
        );
        return if http_error.permanent {
            DeliveryOutcome::Permanent {
                reason,
                cause: smtp_blocked_cause(http_error.refused),
            }
        } else {
            DeliveryOutcome::Temporary {
                reason,
                refused: http_error.refused,
            }
        };
    }

    warn!(
        rcpt = %first_rcpt,
        permanent = http_error.permanent,
        error = %http_error.reason,
        "federation: HTTP /mxdeliv failed, trying SMTP fallback"
    );
    let http_refused = http_error.refused;
    let http_reason = http_error.reason;

    let smtp_host = match target {
        FederationTarget::Host(h) => h.clone(),
        FederationTarget::MxdelivUrl(url) => {
            host_from_mxdeliv_url(url).unwrap_or_else(|| domain.to_string())
        }
    };
    let smtp_job = OutboundJob {
        mail_from: mail_from.to_string(),
        rcpt_to: first_rcpt.to_string(),
        rcpt_tos: if rcpts.len() > 1 {
            rcpts.to_vec()
        } else {
            Vec::new()
        },
        data: signed.to_vec(),
    };
    match crate::federation_smtp::deliver(&smtp_host, &smtp_job, helo, sent).await {
        Ok(()) => {
            record_success(ctx, domain, "SMTP");
            DeliveryOutcome::Success
        }
        Err(e) => {
            warn!(
                rcpt = %first_rcpt,
                host = %smtp_host,
                error = %e,
                "federation: SMTP fallback failed"
            );
            record_failure(ctx, domain, "SMTP");
            DeliveryOutcome::Temporary {
                reason: format!("federation failed (http: {http_reason}; smtp: {e})"),
                refused: refused_by_peer(http_refused, e.answer),
            }
        }
    }
}

/// Sign at send time so queued bytes stay unsigned and retries pick up a fresh `t=`.
async fn federated_rfc822(ctx: &DeliveryContext, job: &OutboundJob) -> Vec<u8> {
    match &ctx.dkim {
        Some(signer) => signer.sign_message(&job.data, &job.mail_from).await,
        None => job.data.clone(),
    }
}

fn helo_name_for(ctx: &DeliveryContext) -> String {
    let raw = ctx.primary_domain.trim();
    if raw.is_empty() {
        return "localhost".into();
    }
    // EHLO identity: bare IPv4, or bracketed form stripped for HELO text conventions.
    let bare = raw.trim_matches(|c| c == '[' || c == ']');
    if is_ipv4_literal(bare) {
        bare.to_string()
    } else {
        bare.to_ascii_lowercase()
    }
}

/// Whether the peer refused the message, given its `/mxdeliv` and SMTP answers.
///
/// An SMTP reply decides. Without one, for example when port 25 is closed, the
/// `/mxdeliv` answer does.
fn refused_by_peer(http_refused: bool, smtp: SmtpAnswer) -> bool {
    match smtp {
        SmtpAnswer::Refused => true,
        SmtpAnswer::Deferred => false,
        SmtpAnswer::None => http_refused,
    }
}

/// Cause of a permanent `/mxdeliv` failure while the policy blocks SMTP: the peer when it
/// refused the message, else the policy that leaves no other path.
fn smtp_blocked_cause(refused: bool) -> FederationFailureReason {
    if refused {
        FederationFailureReason::RemoteRejected
    } else {
        FederationFailureReason::TransportPolicy
    }
}

/// A 4xx from `/mxdeliv` that refuses the message itself. 404 and 405 only mean that the
/// peer has no `/mxdeliv`; 408, 425 and 429 ask to try again.
fn status_refuses_message(status: reqwest::StatusCode) -> bool {
    status.is_client_error() && !matches!(status.as_u16(), 404 | 405 | 408 | 425 | 429)
}

struct PostError {
    reason: String,
    permanent: bool,
    /// The peer refused the message itself (see [`status_refuses_message`]).
    refused: bool,
    /// Last `/mxdeliv` scheme tried or blocked (`"HTTPS"` / `"HTTP"`), for federation stats.
    scheme: &'static str,
}

const HTTPS_BLOCKED: &str = "https blocked by outbound transport policy";
const HTTP_BLOCKED: &str = "http blocked by outbound transport policy";

/// HTTPS then HTTP to `https://{host}/mxdeliv` / `http://{host}/mxdeliv`.
async fn try_mxdeliv_host(
    client: &Client,
    host: &str,
    mail_from: &str,
    rcpts: &[String],
    body: &[u8],
    policy: TransportPolicy,
    sent: &AtomicU64,
) -> Result<&'static str, PostError> {
    if !policy.https && !policy.http {
        return Err(PostError {
            reason: format!("{HTTPS_BLOCKED}; {HTTP_BLOCKED}"),
            permanent: true,
            refused: false,
            scheme: "HTTPS",
        });
    }

    let mut https_err: Option<PostError> = None;
    if policy.https {
        let https_url = format!("https://{host}/mxdeliv");
        match post_mxdeliv(client, &https_url, mail_from, rcpts, body, sent).await {
            Ok(()) => return Ok("HTTPS"),
            Err(e) if e.permanent => return Err(e),
            Err(e) => {
                debug!(%https_url, error = %e.reason, "federation: HTTPS failed, trying HTTP");
                https_err = Some(e);
            }
        }
    }

    if !policy.http {
        let https_reason = https_err
            .map(|e| format!("https: {}", e.reason))
            .unwrap_or_else(|| HTTPS_BLOCKED.into());
        return Err(PostError {
            reason: format!("{https_reason}; {HTTP_BLOCKED}"),
            permanent: false,
            refused: false,
            scheme: "HTTPS",
        });
    }

    let http_url = format!("http://{host}/mxdeliv");
    match post_mxdeliv(client, &http_url, mail_from, rcpts, body, sent).await {
        Ok(()) => Ok("HTTP"),
        Err(e2) => Err(PostError {
            reason: match https_err {
                Some(e) => format!("https: {}; http: {}", e.reason, e2.reason),
                None => format!("{HTTPS_BLOCKED}; http: {}", e2.reason),
            },
            permanent: e2.permanent,
            refused: e2.refused,
            scheme: "HTTP",
        }),
    }
}

/// POST to rewrite URL; if HTTPS fails transiently, retry as HTTP when allowed.
async fn try_mxdeliv_url(
    client: &Client,
    url: &str,
    mail_from: &str,
    rcpts: &[String],
    body: &[u8],
    policy: TransportPolicy,
    sent: &AtomicU64,
) -> Result<&'static str, PostError> {
    let https = url.starts_with("https://");
    if https && !policy.https {
        if !policy.http {
            return Err(PostError {
                reason: format!("{HTTPS_BLOCKED}; {HTTP_BLOCKED}"),
                permanent: true,
                refused: false,
                scheme: "HTTPS",
            });
        }
        let http_url = url.replacen("https://", "http://", 1);
        return match post_mxdeliv(client, &http_url, mail_from, rcpts, body, sent).await {
            Ok(()) => Ok("HTTP"),
            Err(e) => Err(PostError {
                reason: format!("{HTTPS_BLOCKED}; http: {}", e.reason),
                permanent: e.permanent,
                refused: e.refused,
                scheme: "HTTP",
            }),
        };
    }
    if !https && !policy.http {
        return Err(PostError {
            reason: format!("{HTTP_BLOCKED} (endpoint rewrite {url})"),
            permanent: true,
            refused: false,
            scheme: "HTTP",
        });
    }

    match post_mxdeliv(client, url, mail_from, rcpts, body, sent).await {
        Ok(()) => Ok(scheme_label(url)),
        Err(e) if e.permanent => Err(e),
        Err(e) if https && policy.http => {
            let http_url = url.replacen("https://", "http://", 1);
            match post_mxdeliv(client, &http_url, mail_from, rcpts, body, sent).await {
                Ok(()) => Ok("HTTP"),
                Err(e2) => Err(PostError {
                    reason: format!("https: {}; http: {}", e.reason, e2.reason),
                    permanent: e2.permanent,
                    refused: e2.refused,
                    scheme: "HTTP",
                }),
            }
        }
        Err(e) if https => Err(PostError {
            reason: format!("https: {}; {HTTP_BLOCKED}", e.reason),
            permanent: false,
            refused: false,
            scheme: "HTTPS",
        }),
        Err(e) => Err(e),
    }
}

async fn post_mxdeliv(
    client: &Client,
    url: &str,
    mail_from: &str,
    rcpts: &[String],
    body: &[u8],
    sent: &AtomicU64,
) -> Result<(), PostError> {
    let scheme = scheme_label(url);
    let mut req = client.post(url).header("X-Mail-From", mail_from);
    // Send one X-Mail-To header per recipient in this wire chunk (TDD 07-federation & Madmail v1).
    for rcpt in rcpts {
        req = req.header("X-Mail-To", rcpt);
    }
    let res = req.body(body.to_vec()).send().await;
    // Without a connection nothing was sent; any later error may follow a full upload.
    if !matches!(&res, Err(e) if e.is_connect()) {
        sent.fetch_add(body.len() as u64, Ordering::Relaxed);
    }
    let res = res.map_err(|e| {
        // A peer redirecting the POST onto plain HTTP while `http` is blocked is a
        // policy block, so it is permanent like the other transport policy failures.
        if is_cleartext_redirect_blocked(&e) {
            PostError {
                reason: format!("{HTTP_BLOCKED} (refused redirect from {url})"),
                permanent: true,
                refused: false,
                scheme,
            }
        } else {
            PostError {
                reason: e.to_string(),
                permanent: false,
                refused: false,
                scheme,
            }
        }
    })?;

    if res.status().is_success() {
        return Ok(());
    }
    if res.status().is_client_error() {
        return Err(PostError {
            reason: format!(
                "{} {}",
                res.status(),
                res.status().canonical_reason().unwrap_or("")
            ),
            permanent: true,
            refused: status_refuses_message(res.status()),
            scheme,
        });
    }
    Err(PostError {
        reason: format!(
            "{} {}",
            res.status(),
            res.status().canonical_reason().unwrap_or("")
        ),
        permanent: false,
        refused: false,
        scheme,
    })
}

fn record_success(ctx: &DeliveryContext, domain: &str, method: &str) {
    ctx.state
        .federation_tracker
        .record_success(domain, 0, method);
    ctx.state.federation_tracker.decrement_queue(domain);
}

fn record_failure(ctx: &DeliveryContext, domain: &str, method: &str) {
    ctx.state.federation_tracker.record_failure(domain, method);
    ctx.state.federation_tracker.decrement_queue(domain);
}

/// Host suitable for `https://HOST/mxdeliv` (bare IPv4, optional `:port`, bracketed IPv6, DNS).
///
/// Rules:
/// - `host:digits` where `host` has no `:` → keep as-is (IPv4 or DNS name + port)
/// - `[1.2.3.4]:port` → peel to `1.2.3.4:port`
/// - bare IPv4 → bare IPv4
/// - unbracketed IPv6 → `[ipv6]`
/// - `[ipv6]:port` / already-bracketed IPv6 → keep as-is
pub fn mxdeliv_host_for_url(host: &str) -> String {
    let host = host.trim();
    if host.is_empty() {
        return String::new();
    }

    // `[addr]:port` — peel brackets only for IPv4; keep IPv6 bracketed form.
    if host.starts_with('[') {
        if let Some(end) = host.find(']') {
            let inner = &host[1..end];
            let rest = &host[end + 1..];
            if let Some(port) = rest.strip_prefix(':') {
                if !port.is_empty()
                    && port.chars().all(|c| c.is_ascii_digit())
                    && is_ipv4_literal(inner)
                {
                    return format!("{inner}:{port}");
                }
            }
            // Bracketed IPv6 (± port) or bare bracketed IPv4 without port handling below.
            if is_ipv4_literal(inner) && rest.is_empty() {
                return inner.to_string();
            }
            return host.to_string();
        }
    }

    // Unbracketed `left:port` where left has no colon → host (IPv4 or DNS) + numeric port.
    if let Some((left, port)) = host.rsplit_once(':') {
        if !left.is_empty()
            && !left.contains(':')
            && !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
        {
            return format!("{left}:{port}");
        }
    }

    if is_ipv4_literal(host) {
        return host.to_string();
    }

    let bare = host.trim_matches(|c| c == '[' || c == ']');
    if is_ipv4_literal(bare) {
        return bare.to_string();
    }
    if bare.contains(':') {
        // Unbracketed IPv6 (no port form handled above only for single-colon host:port).
        if host.starts_with('[') {
            return host.to_string();
        }
        return format!("[{bare}]");
    }
    bare.to_string()
}

fn normalize_rewrite_url(raw: &str) -> String {
    let mut raw = raw.trim().to_string();
    if !raw.contains("://") {
        raw = format!("https://{raw}");
    }
    let after_scheme = raw[raw.find("://").unwrap_or(0) + 3..].to_string();
    let slash_idx = after_scheme.find('/');
    if slash_idx.is_none() || after_scheme.get(slash_idx.unwrap()..) == Some("/") {
        raw = format!("{}/mxdeliv", raw.trim_end_matches('/'));
    }
    raw
}

fn host_from_mxdeliv_url(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let host_port = rest.split('/').next()?;
    let host = host_port
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port);
    Some(mxdeliv_host_for_url(host))
}

fn scheme_label(url: &str) -> &'static str {
    if url.starts_with("https://") {
        "HTTPS"
    } else {
        "HTTP"
    }
}

const ENDPOINT_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);

async fn resolve_federation_target(ctx: &DeliveryContext, domain: &str) -> FederationTarget {
    let cache_key = domain.to_ascii_lowercase();
    let now = std::time::Instant::now();
    if let Some(entry) = ctx.state.endpoint_override_cache.get(&cache_key) {
        let (ts, ref cached_override) = *entry.value();
        if now.duration_since(ts) < ENDPOINT_CACHE_TTL {
            return match cached_override {
                Some(h) if h.contains("://") => {
                    FederationTarget::MxdelivUrl(normalize_rewrite_url(h))
                }
                Some(h) => FederationTarget::Host(mxdeliv_host_for_url(h)),
                None => FederationTarget::Host(mxdeliv_host_for_url(domain)),
            };
        }
    }

    let mut found: Option<String> = None;
    for key in lookup_keys(domain) {
        let row: Option<(String,)> = chatmail_db::db_fetch_optional!(
            &ctx.pool,
            (String,),
            "SELECT target_host FROM dns_overrides WHERE lookup_key = ?",
            key
        )
        .ok()
        .flatten();
        if let Some((h,)) = row {
            let h = h.trim();
            if !h.is_empty() {
                found = Some(h.to_string());
                break;
            }
        }
    }
    ctx.state
        .endpoint_override_cache
        .insert(cache_key, (now, found.clone()));
    match found {
        Some(h) if h.contains("://") => FederationTarget::MxdelivUrl(normalize_rewrite_url(&h)),
        Some(h) => FederationTarget::Host(mxdeliv_host_for_url(&h)),
        None => FederationTarget::Host(mxdeliv_host_for_url(domain)),
    }
}

/// Match Madmail endpoint_cache key forms (`1.1.1.1` vs `[1.1.1.1]`).
fn lookup_keys(domain: &str) -> Vec<String> {
    let lower = domain.to_ascii_lowercase();
    let stripped = lower.trim_matches(|c| c == '[' || c == ']');
    let mut keys = vec![lower.clone()];
    if stripped != lower {
        keys.push(stripped.to_string());
    }
    if !lower.starts_with('[') && stripped.contains('.') {
        keys.push(format!("[{stripped}]"));
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_rewrite_appends_mxdeliv() {
        assert_eq!(normalize_rewrite_url("1.1.1.1"), "https://1.1.1.1/mxdeliv");
        assert_eq!(
            normalize_rewrite_url("https://relay.example.com"),
            "https://relay.example.com/mxdeliv"
        );
    }

    #[test]
    fn ipv4_with_port_not_wrapped_as_ipv6() {
        assert_eq!(mxdeliv_host_for_url("127.0.0.1:19080"), "127.0.0.1:19080");
        assert_eq!(mxdeliv_host_for_url("127.0.0.1"), "127.0.0.1");
        assert_eq!(mxdeliv_host_for_url("2001:db8::1"), "[2001:db8::1]");
    }

    #[test]
    fn host_port_forms_for_exchanger_and_dns() {
        assert_eq!(mxdeliv_host_for_url("localhost:19080"), "localhost:19080");
        assert_eq!(
            mxdeliv_host_for_url("relay.example:19080"),
            "relay.example:19080"
        );
        assert_eq!(mxdeliv_host_for_url("[127.0.0.1]:19080"), "127.0.0.1:19080");
        assert_eq!(
            mxdeliv_host_for_url("[2001:db8::1]:19080"),
            "[2001:db8::1]:19080"
        );
        assert_eq!(mxdeliv_host_for_url("[127.0.0.1]"), "127.0.0.1");
    }

    use wiremock::{Mock, MockServer, ResponseTemplate};

    const RCPT_DOMAIN: &str = "other.org";

    async fn test_ctx(policy: TransportPolicy) -> (DeliveryContext, tempfile::TempDir) {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = std::sync::Arc::new(chatmail_state::AppState::new(dir.path(), pool.clone()));
        state.federation_transport.set(policy);
        let ctx = DeliveryContext {
            pool,
            state,
            primary_domain: "example.org".into(),
            local_domains: vec!["example.org".into()],
            dkim: None,
        };
        (ctx, dir)
    }

    /// Deliver to `RCPT_DOMAIN` with `target` as its endpoint rewrite.
    async fn deliver_via(
        policy: TransportPolicy,
        target: &str,
    ) -> (DeliveryOutcome, DeliveryContext, tempfile::TempDir) {
        let (ctx, dir) = test_ctx(policy).await;
        chatmail_db::set_endpoint_override(&ctx.pool, RCPT_DOMAIN, target, "test")
            .await
            .unwrap();
        let outcome = deliver_remote(
            &ctx,
            &OutboundJob::single(
                "a@example.org".into(),
                format!("b@{RCPT_DOMAIN}"),
                b"test".to_vec(),
            ),
        )
        .await;
        (outcome, ctx, dir)
    }

    fn stats(ctx: &DeliveryContext) -> chatmail_state::tracker::FederationStatRow {
        ctx.state
            .federation_tracker
            .snapshot()
            .into_iter()
            .find(|r| r.domain == RCPT_DOMAIN)
            .expect("federation stat row for recipient domain")
    }

    /// Plain-HTTP `/mxdeliv` peer. An `https://` URL to it fails at the TLS handshake,
    /// which is a transient error, so the code moves on to plain HTTP when allowed.
    async fn http_peer(status: u16) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::method("POST"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        server
    }

    async fn requests(server: &MockServer) -> usize {
        server.received_requests().await.unwrap_or_default().len()
    }

    const HTTPS_ONLY: TransportPolicy = TransportPolicy {
        https: true,
        http: false,
        smtp: false,
    };
    const NO_SMTP: TransportPolicy = TransportPolicy {
        https: true,
        http: true,
        smtp: false,
    };

    #[tokio::test]
    async fn http_blocked_host_target_never_posts_cleartext() {
        let peer = http_peer(200).await;
        let host = peer.address().to_string();
        let (outcome, ctx, _dir) = deliver_via(HTTPS_ONLY, &host).await;
        assert_eq!(requests(&peer).await, 0, "http:// must not be dialed");
        match outcome {
            DeliveryOutcome::Temporary { reason, .. } => {
                assert!(reason.contains(HTTP_BLOCKED), "{reason}");
                assert!(
                    reason.contains("smtp blocked by outbound transport policy"),
                    "{reason}"
                );
                assert!(reason.contains(RCPT_DOMAIN), "{reason}");
            }
            other => panic!("expected temporary failure, got {other:?}"),
        }
        let row = stats(&ctx);
        assert_eq!(row.failed_https, 1);
        assert_eq!(row.queued_messages, 0);
    }

    #[tokio::test]
    async fn http_allowed_host_target_falls_back_to_cleartext() {
        let peer = http_peer(200).await;
        let host = peer.address().to_string();
        let (outcome, ctx, _dir) = deliver_via(NO_SMTP, &host).await;
        assert!(matches!(outcome, DeliveryOutcome::Success), "{outcome:?}");
        assert_eq!(requests(&peer).await, 1);
        assert_eq!(stats(&ctx).success_http, 1);
    }

    #[tokio::test]
    async fn http_blocked_rewrite_urls_never_post_cleartext() {
        let peer = http_peer(200).await;
        let addr = peer.address().to_string();

        let (outcome, ctx, _dir) = deliver_via(HTTPS_ONLY, &format!("http://{addr}/mxdeliv")).await;
        match outcome {
            DeliveryOutcome::Permanent { reason, .. } => {
                assert!(reason.contains(HTTP_BLOCKED), "{reason}");
                assert!(reason.contains(RCPT_DOMAIN), "{reason}");
            }
            other => panic!("expected permanent policy failure, got {other:?}"),
        }
        assert_eq!(stats(&ctx).failed_http, 1);

        let (outcome, _ctx, _dir) =
            deliver_via(HTTPS_ONLY, &format!("https://{addr}/mxdeliv")).await;
        match outcome {
            DeliveryOutcome::Temporary { reason, .. } => {
                assert!(reason.contains(HTTP_BLOCKED), "{reason}");
            }
            other => panic!("expected temporary failure, got {other:?}"),
        }
        assert_eq!(requests(&peer).await, 0, "http:// must not be dialed");
    }

    #[tokio::test]
    async fn smtp_blocked_records_http_failure() {
        let peer = http_peer(503).await;
        let url = format!("http://{}/mxdeliv", peer.address());
        let (outcome, ctx, _dir) = deliver_via(NO_SMTP, &url).await;
        match outcome {
            DeliveryOutcome::Temporary { reason, .. } => {
                assert!(reason.contains("503"), "{reason}");
                assert!(
                    reason.contains("smtp blocked by outbound transport policy"),
                    "{reason}"
                );
            }
            other => panic!("expected temporary failure, got {other:?}"),
        }
        let row = stats(&ctx);
        assert_eq!(row.failed_http, 1);
        assert_eq!(row.queued_messages, 0);
        assert_eq!(requests(&peer).await, 1);
    }

    #[tokio::test]
    async fn smtp_blocked_client_error_is_permanent_policy_failure() {
        let peer = http_peer(404).await;
        let url = format!("http://{}/mxdeliv", peer.address());
        let (outcome, ctx, _dir) = deliver_via(NO_SMTP, &url).await;
        match outcome {
            DeliveryOutcome::Permanent { reason, .. } => {
                assert!(reason.contains("404"), "{reason}");
                assert!(
                    reason.contains("smtp blocked by outbound transport policy"),
                    "{reason}"
                );
                assert!(reason.contains(RCPT_DOMAIN), "{reason}");
            }
            other => panic!("expected permanent failure, got {other:?}"),
        }
        assert_eq!(stats(&ctx).failed_http, 1);
    }

    #[tokio::test]
    async fn all_blocked_transports_fail_before_dialing() {
        let (ctx, _dir) = test_ctx(TransportPolicy {
            https: false,
            http: false,
            smtp: false,
        })
        .await;
        let outcome = deliver_remote(
            &ctx,
            &OutboundJob::single(
                "a@example.org".into(),
                "b@other.org".into(),
                b"test".to_vec(),
            ),
        )
        .await;
        match outcome {
            DeliveryOutcome::Permanent { reason, .. } => {
                assert!(
                    reason.starts_with(chatmail_state::ALL_BLOCKED_REASON),
                    "{reason}"
                );
                assert!(reason.contains("other.org"), "{reason}");
            }
            other => panic!("expected permanent policy failure, got {other:?}"),
        }
        assert!(ctx.state.federation_tracker.snapshot().is_empty());
    }

    #[tokio::test]
    async fn domain_override_blocks_before_dialing() {
        let pool = chatmail_db::init_memory_db().await.unwrap();
        chatmail_state::update_domain_transports(
            &pool,
            "Other.ORG",
            &[
                (chatmail_state::TransportName::Https, Some(false)),
                (chatmail_state::TransportName::Http, Some(false)),
                (chatmail_state::TransportName::Smtp, Some(false)),
            ],
        )
        .await
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = std::sync::Arc::new(chatmail_state::AppState::new(dir.path(), pool.clone()));
        state.federation_transport.hydrate(&pool).await.unwrap();
        assert!(state.federation_transport.get().any_allowed());
        let ctx = DeliveryContext {
            pool,
            state,
            primary_domain: "example.org".into(),
            local_domains: vec!["example.org".into()],
            dkim: None,
        };
        let outcome = deliver_remote(
            &ctx,
            &OutboundJob::single(
                "a@example.org".into(),
                "b@other.org".into(),
                b"test".to_vec(),
            ),
        )
        .await;
        match outcome {
            DeliveryOutcome::Permanent { reason, .. } => {
                assert!(
                    reason.starts_with(chatmail_state::ALL_BLOCKED_REASON),
                    "{reason}"
                );
                assert!(reason.contains("other.org"), "{reason}");
            }
            other => panic!("expected permanent policy failure, got {other:?}"),
        }
        assert!(ctx.state.federation_tracker.snapshot().is_empty());
    }

    #[tokio::test]
    async fn bad_rcpt_and_policy_rejections_are_permanent() {
        let (ctx, _dir) = test_ctx(NO_SMTP).await;
        let job =
            |rcpt: &str| OutboundJob::single("a@example.org".into(), rcpt.into(), b"x".to_vec());
        match deliver_remote(&ctx, &job("no-at-sign")).await {
            DeliveryOutcome::Permanent { reason, .. } => assert_eq!(reason, "bad rcpt address"),
            other => panic!("{other:?}"),
        }
        ctx.state
            .federation_policy
            .set_global_mode(chatmail_state::PolicyMode::Reject);
        match deliver_remote(&ctx, &job(&format!("b@{RCPT_DOMAIN}"))).await {
            DeliveryOutcome::Permanent { reason, .. } => {
                assert_eq!(reason, "Federation policy rejection")
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn https_rewrite_to_a_plain_peer_falls_back_to_http() {
        let peer = http_peer(200).await;
        let url = format!("https://{}/mxdeliv", peer.address());
        let (outcome, ctx, _dir) = deliver_via(NO_SMTP, &url).await;
        assert!(matches!(outcome, DeliveryOutcome::Success), "{outcome:?}");
        assert_eq!(requests(&peer).await, 1);
        assert_eq!(stats(&ctx).success_http, 1);

        // Both fail: the reason names each scheme.
        let peer = http_peer(500).await;
        let url = format!("https://{}/mxdeliv", peer.address());
        let (outcome, _ctx, _dir) = deliver_via(NO_SMTP, &url).await;
        match outcome {
            DeliveryOutcome::Temporary { reason, .. } => {
                assert!(reason.contains("https:"), "{reason}");
                assert!(reason.contains("http:"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// A `/mxdeliv` 4xx is final while SMTP is blocked. It counts for the peer when the peer
    /// refused the message, and for the policy when only the blocked SMTP path was left.
    #[tokio::test]
    async fn smtp_blocked_client_error_names_who_refused() {
        use FederationFailureReason::{RemoteRejected, TransportPolicy as Policy};
        for (status, expected) in [
            (403, RemoteRejected),
            (413, RemoteRejected),
            (404, Policy),
            (405, Policy),
            (429, Policy),
        ] {
            let peer = http_peer(status).await;
            let url = format!("http://{}/mxdeliv", peer.address());
            match deliver_via(NO_SMTP, &url).await.0 {
                DeliveryOutcome::Permanent { cause, .. } => assert_eq!(cause, expected, "{status}"),
                other => panic!("{status}: {other:?}"),
            }
        }
    }

    #[test]
    fn smtp_reply_decides_before_the_http_answer() {
        assert!(refused_by_peer(false, SmtpAnswer::Refused));
        assert!(!refused_by_peer(true, SmtpAnswer::Deferred));
        assert!(refused_by_peer(true, SmtpAnswer::None));
        assert!(!refused_by_peer(false, SmtpAnswer::None));
    }

    #[tokio::test]
    async fn recipient_without_a_domain_is_a_bad_address() {
        let (ctx, _dir) = test_ctx(NO_SMTP).await;
        for rcpt in ["no-at-sign", "a@", "a@.", "a@[]"] {
            let job = OutboundJob::single("a@example.org".into(), rcpt.into(), b"x".to_vec());
            match deliver_remote(&ctx, &job).await {
                DeliveryOutcome::Permanent { cause, .. } => {
                    assert_eq!(cause, FederationFailureReason::BadAddress, "{rcpt}")
                }
                other => panic!("{rcpt}: {other:?}"),
            }
        }
        assert!(ctx.state.federation_tracker.snapshot().is_empty());
    }

    struct PartialChunkResponder {
        fail_recipient: &'static str,
    }

    impl wiremock::Respond for PartialChunkResponder {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let has_fail = request
                .headers
                .get_all("x-mail-to")
                .iter()
                .any(|v| v.to_str().ok() == Some(self.fail_recipient));
            if has_fail {
                ResponseTemplate::new(503)
            } else {
                ResponseTemplate::new(200)
            }
        }
    }

    #[tokio::test]
    async fn every_post_on_the_wire_counts_for_local_senders_only() {
        let fed = BandwidthCategory::Federation;
        let peer = http_peer(503).await;
        let (ctx, _dir) = test_ctx(NO_SMTP).await;
        ctx.state.auth.insert("a@example.org", "hash");
        chatmail_db::set_endpoint_override(
            &ctx.pool,
            RCPT_DOMAIN,
            &format!("http://{}/mxdeliv", peer.address()),
            "test",
        )
        .await
        .unwrap();
        // A retry is sent again, so it counts again; bounces and unknown senders have no account.
        for from in ["A@example.org", "a@example.org", "", "ghost@example.org"] {
            let job =
                OutboundJob::single(from.into(), format!("b@{RCPT_DOMAIN}"), b"test".to_vec());
            deliver_remote(&ctx, &job).await;
        }
        assert_eq!(requests(&peer).await, 4);
        let bandwidth = &ctx.state.bandwidth;
        assert_eq!(bandwidth.pending_site(fed).bytes_out, 16);
        assert_eq!(bandwidth.pending_user("a@example.org", fed).bytes_out, 8);
        assert_eq!(
            bandwidth.pending_user("ghost@example.org", fed).bytes_out,
            0
        );
    }

    #[tokio::test]
    async fn refused_connections_count_no_bytes() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let url = format!("http://127.0.0.1:{port}/mxdeliv");
        let (_, ctx, _dir) = deliver_via(NO_SMTP, &url).await;
        let n = ctx
            .state
            .bandwidth
            .pending_site(BandwidthCategory::Federation);
        assert_eq!(n.bytes_out, 0);
    }

    #[tokio::test]
    async fn large_domain_batch_chunks_at_64_and_reports_partial_failure() {
        // 130 recipients on one domain -> 3 HTTP POST chunks: 64 + 64 + 2.
        let rcpts: Vec<String> = (0..130).map(|i| format!("u{i}@{RCPT_DOMAIN}")).collect();
        let job = OutboundJob {
            mail_from: "a@example.org".into(),
            rcpt_to: rcpts[0].clone(),
            rcpt_tos: rcpts.clone(),
            data: b"From: a@example.org\r\nSubject: grp\r\n\r\nhi".to_vec(),
        };

        // 1. All chunks succeed.
        let peer_ok = http_peer(200).await;
        let (ctx_ok, _dir_ok) = test_ctx(NO_SMTP).await;
        chatmail_db::set_endpoint_override(
            &ctx_ok.pool,
            RCPT_DOMAIN,
            &format!("http://{}/mxdeliv", peer_ok.address()),
            "test",
        )
        .await
        .unwrap();
        let out = deliver_remote(&ctx_ok, &job).await;
        assert!(matches!(out, DeliveryOutcome::Success), "{out:?}");
        let reqs = peer_ok.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 3, "130 recipients must chunk into 3 POSTs");
        let mut counts: Vec<usize> = reqs
            .iter()
            .map(|r| r.headers.get_all("x-mail-to").iter().count())
            .collect();
        counts.sort();
        assert_eq!(counts, vec![2, 64, 64]);
        assert_eq!(stats(&ctx_ok).success_http, 3);
        assert_eq!(
            ctx_ok
                .state
                .bandwidth
                .pending_site(BandwidthCategory::Federation)
                .bytes_out,
            3 * job.data.len() as u64
        );

        // 2. Chunk containing u64 fails 503 while the other two chunks succeed (64 + 2 = 66).
        let peer_part = MockServer::start().await;
        Mock::given(wiremock::matchers::method("POST"))
            .respond_with(PartialChunkResponder {
                fail_recipient: "u64@other.org",
            })
            .mount(&peer_part)
            .await;
        let (ctx_part, _dir_part) = test_ctx(NO_SMTP).await;
        chatmail_db::set_endpoint_override(
            &ctx_part.pool,
            RCPT_DOMAIN,
            &format!("http://{}/mxdeliv", peer_part.address()),
            "test",
        )
        .await
        .unwrap();
        let out_part = deliver_remote(&ctx_part, &job).await;
        match out_part {
            DeliveryOutcome::PartialTemporary {
                delivered_count,
                failed_rcpts,
                ..
            } => {
                assert_eq!(delivered_count, 66);
                assert_eq!(failed_rcpts.len(), 64);
                assert!(failed_rcpts.iter().any(|r| r == "u64@other.org"));
                assert!(!failed_rcpts.iter().any(|r| r == "u0@other.org"));
            }
            other => panic!("expected PartialTemporary, got {other:?}"),
        }
        assert_eq!(stats(&ctx_part).success_http, 2);
        assert_eq!(stats(&ctx_part).failed_http, 1);
    }
}
