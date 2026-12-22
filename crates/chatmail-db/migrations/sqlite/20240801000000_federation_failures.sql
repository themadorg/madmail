-- Final outbound federation failures, counted per peer domain, reason code and hour.
-- Holds no addresses, message ids or error text (No-Log); rows older than 30 days are pruned.
CREATE TABLE IF NOT EXISTS federation_failures (
    domain TEXT NOT NULL,
    reason TEXT NOT NULL,
    hour INTEGER NOT NULL,
    count INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (domain, reason, hour)
);
CREATE INDEX IF NOT EXISTS federation_failures_hour_idx ON federation_failures (hour);
