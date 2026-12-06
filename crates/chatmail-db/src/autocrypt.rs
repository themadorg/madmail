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

/// List stored Autocrypt peers as `(addr, updated_at)` (no keydata).
pub async fn list_autocrypt_peers(pool: &DbPool) -> Result<Vec<(String, i64)>> {
    crate::db_fetch_all!(
        pool,
        (String, i64),
        "SELECT addr, updated_at FROM autocrypt_peers ORDER BY addr"
    )
}

/// List stored Autocrypt peers including keydata: `(addr, keydata, updated_at)`.
pub async fn list_autocrypt_peers_with_keydata(pool: &DbPool) -> Result<Vec<(String, String, i64)>> {
    crate::db_fetch_all!(
        pool,
        (String, String, i64),
        "SELECT addr, keydata, updated_at FROM autocrypt_peers ORDER BY addr"
    )
}

/// Remove a stored Autocrypt peer. Returns `true` if a row existed.
pub async fn delete_autocrypt_peer(pool: &DbPool, addr: &str) -> Result<bool> {
    let addr = normalize_addr(addr);
    if addr.is_empty() {
        return Ok(false);
    }
    let existed = get_autocrypt_keydata(pool, &addr).await?.is_some();
    if !existed {
        return Ok(false);
    }
    crate::db_execute!(pool, "DELETE FROM autocrypt_peers WHERE addr = ?", addr)?;
    Ok(true)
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

    #[tokio::test]
    async fn autocrypt_peer_list_and_delete() {
        let pool = init_memory_db().await.unwrap();
        upsert_autocrypt_peer(&pool, "a@test", "YWJjZA==")
            .await
            .unwrap();
        upsert_autocrypt_peer(&pool, "b@test", "ZGVjZg==")
            .await
            .unwrap();
        let listed = list_autocrypt_peers(&pool).await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].0, "a@test");
        assert!(delete_autocrypt_peer(&pool, "A@Test").await.unwrap());
        assert!(!delete_autocrypt_peer(&pool, "a@test").await.unwrap());
        let listed = list_autocrypt_peers(&pool).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0, "b@test");
    }
}
