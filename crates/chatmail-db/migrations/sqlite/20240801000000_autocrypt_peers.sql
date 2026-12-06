-- Cached Autocrypt public keys observed on authenticated submission / local delivery.
-- Used by admin notices so Delta Chat recipients can receive PGP/MIME without an
-- explicit recipient_key on every POST.
CREATE TABLE IF NOT EXISTS autocrypt_peers (
    addr TEXT PRIMARY KEY NOT NULL,
    keydata TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
