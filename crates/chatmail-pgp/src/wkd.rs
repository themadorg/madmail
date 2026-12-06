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

//! Web Key Directory (WKD) helpers — local-part hashing for `hu` labels.

use sha1::{Digest, Sha1};

const ZBASE32_ALPHABET: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";

/// Local-part SHA-1, z-base32 encoded (WKD `hu` label). 20-byte digest → 32 chars.
pub fn wkd_local_hash(local_part: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(local_part.to_ascii_lowercase().as_bytes());
    zbase32_encode(&hasher.finalize())
}

fn zbase32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut buffer: u64 = 0;
    let mut bits_left: u32 = 0;
    for &byte in data {
        buffer = (buffer << 8) | u64::from(byte);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            let idx = ((buffer >> bits_left) & 31) as usize;
            out.push(ZBASE32_ALPHABET[idx] as char);
        }
    }
    if bits_left > 0 {
        let idx = ((buffer << (5 - bits_left)) & 31) as usize;
        out.push(ZBASE32_ALPHABET[idx] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wkd_hash_is_32_char_zbase32() {
        let h = wkd_local_hash("Joe.Doe");
        assert_eq!(h.len(), 32);
        assert_eq!(h, wkd_local_hash("joe.doe"));
        assert!(h.chars().all(|c| ZBASE32_ALPHABET.contains(&(c as u8))));
        // Stable vector for joe.doe (SHA-1 → z-base32).
        assert_eq!(h, "iy9q119eutrkn8s1mk4r39qejnbu3n5q");
    }
}
