-- Network payload bytes. Site totals are kept per UTC day, per-account totals per UTC month
-- only, so the database never holds a day-by-day activity record of an account (No-Log).
CREATE TABLE IF NOT EXISTS bandwidth_site_daily (
    day TEXT NOT NULL,
    category TEXT NOT NULL,
    bytes_in INTEGER NOT NULL DEFAULT 0,
    bytes_out INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, category)
);
CREATE TABLE IF NOT EXISTS bandwidth_user_monthly (
    month TEXT NOT NULL,
    username TEXT NOT NULL,
    category TEXT NOT NULL,
    bytes_in INTEGER NOT NULL DEFAULT 0,
    bytes_out INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (month, username, category)
);
