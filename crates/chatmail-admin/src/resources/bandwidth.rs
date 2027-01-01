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

//! Network byte totals for the site and per account (TDD 22-bandwidth-monitoring).

use chatmail_db::{
    bandwidth_day, bandwidth_month, count_bandwidth_users, list_site_bandwidth,
    list_user_bandwidth, previous_bandwidth_month, BandwidthCategory, ByteCount,
    BANDWIDTH_SITE_RETENTION_DAYS,
};
use serde_json::{json, Map, Value};

use super::status_storage::db_err;
use super::AdminResult;
use crate::AdminState;

const DEFAULT_DAYS: i64 = 30;
const DEFAULT_USERS: i64 = 50;
const MAX_USERS: i64 = 500;

fn int_field(body: &Value, name: &str, default: i64, max: i64) -> Result<i64, (u16, String)> {
    match body.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => match v.as_i64() {
            Some(n) if (1..=max).contains(&n) => Ok(n),
            _ => Err((400, format!("{name} must be an integer from 1 to {max}"))),
        },
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn bytes_json(n: ByteCount) -> Value {
    json!({ "bytes_in": n.bytes_in, "bytes_out": n.bytes_out })
}

/// Every category, with zeros for those without traffic.
fn categories_json<'a>(rows: impl Iterator<Item = (&'a str, ByteCount)>) -> Value {
    let mut sums = [ByteCount::default(); BandwidthCategory::COUNT];
    for (name, bytes) in rows {
        if let Some(i) = BandwidthCategory::ALL
            .iter()
            .position(|c| c.as_str() == name)
        {
            sums[i].add(bytes);
        }
    }
    let map: Map<String, Value> = BandwidthCategory::ALL
        .iter()
        .zip(sums)
        .map(|(c, n)| (c.as_str().to_string(), bytes_json(n)))
        .collect();
    Value::Object(map)
}

fn total<'a>(rows: impl Iterator<Item = &'a ByteCount>) -> ByteCount {
    rows.fold(ByteCount::default(), |mut sum, n| {
        sum.add(*n);
        sum
    })
}

/// `GET /admin/bandwidth`: month to date and a daily series. Body: optional `days`.
pub async fn site(st: &AdminState, method: &str, body: &Value) -> AdminResult {
    if method != "GET" {
        return Err((405, "use GET".into()));
    }
    let days = int_field(body, "days", DEFAULT_DAYS, BANDWIDTH_SITE_RETENTION_DAYS)?;
    let now = now_unix();
    st.app
        .flush_bandwidth(&st.pool, now)
        .await
        .map_err(db_err)?;

    let month = bandwidth_month(now);
    let month_start = format!("{month}-01");
    let since = bandwidth_day(now - (days - 1) * 86_400);
    let rows = list_site_bandwidth(&st.pool, since.as_str().min(month_start.as_str()))
        .await
        .map_err(db_err)?;

    let in_month: Vec<_> = rows.iter().filter(|r| r.day.starts_with(&month)).collect();
    let series: Vec<Value> = rows
        .chunk_by(|a, b| a.day == b.day)
        .filter(|day| day[0].day >= since)
        .map(|day| {
            let sum = total(day.iter().map(|r| &r.bytes));
            json!({
                "day": day[0].day,
                "bytes_in": sum.bytes_in,
                "bytes_out": sum.bytes_out,
                "by_category": categories_json(day.iter().map(|r| (r.category.as_str(), r.bytes))),
            })
        })
        .collect();
    let month_total = total(in_month.iter().map(|r| &r.bytes));
    Ok((
        200,
        Some(json!({
            "month": month,
            "bytes_in": month_total.bytes_in,
            "bytes_out": month_total.bytes_out,
            "by_category": categories_json(
                in_month.iter().map(|r| (r.category.as_str(), r.bytes))
            ),
            "since": since,
            "days": series,
        })),
    ))
}

/// `GET /admin/bandwidth/users`: accounts by traffic in one month.
///
/// Body: optional `month` (`current` or `previous`), `limit` and `username`.
pub async fn users(st: &AdminState, method: &str, body: &Value) -> AdminResult {
    if method != "GET" {
        return Err((405, "use GET".into()));
    }
    let limit = int_field(body, "limit", DEFAULT_USERS, MAX_USERS)?;
    let now = now_unix();
    let month = match body.get("month") {
        None | Some(Value::Null) => bandwidth_month(now),
        Some(v) => match v.as_str() {
            Some("current") => bandwidth_month(now),
            Some("previous") => previous_bandwidth_month(now),
            _ => return Err((400, "month must be \"current\" or \"previous\"".into())),
        },
    };
    let username = match body.get("username") {
        None | Some(Value::Null) => None,
        Some(Value::String(u)) if !u.trim().is_empty() => {
            Some(chatmail_auth::normalize_username(u.trim()).map_err(|e| (400, e.to_string()))?)
        }
        Some(_) => return Err((400, "username must be a non-empty string".into())),
    };
    st.app
        .flush_bandwidth(&st.pool, now)
        .await
        .map_err(db_err)?;

    let rows = list_user_bandwidth(&st.pool, &month, username.as_deref(), limit)
        .await
        .map_err(db_err)?;
    let total_users = count_bandwidth_users(&st.pool, &month)
        .await
        .map_err(db_err)?;
    let users: Vec<Value> = rows
        .iter()
        .map(|u| {
            let mut by_category =
                categories_json(u.by_category.iter().map(|(c, n)| (c.as_str(), *n)));
            // Not known per account, and a zero would say that the account made no calls.
            if let Some(map) = by_category.as_object_mut() {
                map.remove(BandwidthCategory::TurnRelay.as_str());
            }
            json!({
                "username": u.username,
                "bytes_in": u.total.bytes_in,
                "bytes_out": u.total.bytes_out,
                "by_category": by_category,
            })
        })
        .collect();
    Ok((
        200,
        Some(json!({ "month": month, "users": users, "total_users": total_users })),
    ))
}
