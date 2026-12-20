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

use chatmail_types::{wrap_ip_domain, ChatmailError, Result};

/// Normalize email username (Madmail `auth.NormalizeUsername`: case-fold + IP brackets).
pub fn normalize_username(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let (local, domain) = trimmed
        .rsplit_once('@')
        .ok_or_else(|| ChatmailError::config("invalid email address"))?;
    let domain_trim = domain.trim();
    let domain_bare = domain_trim.trim_matches(|c| c == '[' || c == ']');
    // Fast path for already-canonical lowercase DNS addresses (99.9% of chatmail recipients):
    // single allocation instead of 4-5 intermediate Strings.
    let first_is_digit = domain_bare
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_digit);
    let is_ipv4 = first_is_digit && domain_bare.parse::<std::net::Ipv4Addr>().is_ok();
    let is_ipv6 =
        !is_ipv4 && domain_bare.contains(':') && domain_bare.parse::<std::net::Ipv6Addr>().is_ok();
    if !is_ipv4 && !is_ipv6 {
        let mut out = String::with_capacity(local.len() + 1 + domain_trim.len());
        if local.bytes().any(|b| b.is_ascii_uppercase()) {
            out.extend(local.chars().map(|c| c.to_ascii_lowercase()));
        } else {
            out.push_str(local);
        }
        out.push('@');
        if domain_trim.bytes().any(|b| b.is_ascii_uppercase()) {
            out.extend(domain_trim.chars().map(|c| c.to_ascii_lowercase()));
        } else {
            out.push_str(domain_trim);
        }
        return Ok(out);
    }
    Ok(format!(
        "{}@{}",
        local.to_ascii_lowercase(),
        wrap_ip_domain(domain).to_ascii_lowercase()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P3-UT01
    #[test]
    fn p3_ut01_test_precis_casefold() {
        assert_eq!(
            normalize_username("User@Domain.com").unwrap(),
            "user@domain.com"
        );
        assert_eq!(
            normalize_username("User@1.2.3.4").unwrap(),
            "user@[1.2.3.4]"
        );
    }
}
