-- Slacker schema. Applied at daemon startup (idempotent).

CREATE TABLE IF NOT EXISTS channels (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL DEFAULT '',
    workspace  TEXT NOT NULL DEFAULT '',
    last_seen  INTEGER NOT NULL DEFAULT (strftime('%s','now'))
);

CREATE TABLE IF NOT EXISTS messages (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id   TEXT NOT NULL,
    ts           TEXT NOT NULL,
    user         TEXT NOT NULL DEFAULT '',
    text         TEXT NOT NULL DEFAULT '',
    thread_ts    TEXT,
    permalink    TEXT,
    raw_json     TEXT,
    ingested_at  INTEGER NOT NULL DEFAULT (strftime('%s','now')),
    UNIQUE(channel_id, ts)
);
CREATE INDEX IF NOT EXISTS idx_messages_channel ON messages(channel_id, ts);
CREATE INDEX IF NOT EXISTS idx_messages_thread  ON messages(channel_id, thread_ts);

CREATE TABLE IF NOT EXISTS reactions (
    channel_id TEXT NOT NULL,
    ts         TEXT NOT NULL,
    emoji      TEXT NOT NULL,
    user       TEXT NOT NULL DEFAULT '',
    count      INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (channel_id, ts, emoji, user)
);

CREATE TABLE IF NOT EXISTS alert_rules (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    kind           TEXT NOT NULL,            -- keyword | regex | mention | channel | reaction
    pattern        TEXT NOT NULL DEFAULT '',
    channel_filter TEXT,
    enabled        INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS alerts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_id      INTEGER,
    channel_id   TEXT NOT NULL,
    ts           TEXT NOT NULL,
    summary      TEXT NOT NULL DEFAULT '',
    matched_at   INTEGER NOT NULL DEFAULT (strftime('%s','now')),
    acknowledged INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_alerts_time ON alerts(matched_at);
