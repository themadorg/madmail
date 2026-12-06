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

//! Durable Autocrypt peer public keys (keydata) for admin notice encryption.

use crate::pool::DbPool;
use chatmail_types::Result;

/// Normalize an email address for the autocrypt_peers primary key.
pub fn normalize_addr(addr: &str) -> String {
    addr.trim()
        .trim_matches(|c| c == '<' || c == '>')
        .to_ascii_lowercase()
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Upsert Autocrypt `keydata` (standard base64) for `addr`.
pub async fn upsert_autocrypt_peer(pool: &DbPool, addr: &str, keydata: &str) -> Result<()> {
    let addr = normalize_addr(addr);
    if addr.is_empty() || !addr.contains('@') || keydata.trim().is_empty() {
        return Ok(());
    }
    let keydata = keydata.split_whitespace().collect::<String>();
    let updated_at = now_unix();
    crate::db_execute!(
        pool,
        "INSERT INTO autocrypt_peers (addr, keydata, updated_at) VALUES (?, ?, ?) \
         ON CONFLICT(addr) DO UPDATE SET keydata = excluded.keydata, updated_at = excluded.updated_at",
        addr,
        keydata,
        updated_at
    )?;
    Ok(())
}

/// Fetch stored Autocrypt keydata for `addr`, if any.
pub async fn get_autocrypt_keydata(pool: &DbPool, addr: &str) -> Result<Option<String>> {
    let addr = normalize_addr(addr);
    if addr.is_empty() {
        return Ok(None);
    }
    crate::db_fetch_optional!(
        pool,
        (String,),
        "SELECT keydata FROM autocrypt_peers WHERE addr = ?",
        addr
    )
    .map(|row| row.map(|(k,)| k))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_memory_db;

    #[tokio::test]
    async fn autocrypt_peer_roundtrip() {
        let pool = init_memory_db().await.unwrap();
        assert!(get_autocrypt_keydata(&pool, "a@test")
            .await
            .unwrap()
            .is_none());
        upsert_autocrypt_peer(&pool, "A@Test", "YWJjZA==")
            .await
            .unwrap();
        let got = get_autocrypt_keydata(&pool, "a@test")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, "YWJjZA==");
        upsert_autocrypt_peer(&pool, "a@test", "ZGVjZg==")
            .await
            .unwrap();
        let got = get_autocrypt_keydata(&pool, "a@test")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, "ZGVjZg==");
    }
}
