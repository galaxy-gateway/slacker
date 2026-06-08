-- File/snippet attachment metadata (#34). Metadata only — no bytes are stored (download is #35).
-- Keyed to the owning message by (channel_id, ts), so a message's or thread reply's attachments are
-- found by the same key used everywhere else. Re-scrapes upsert on (channel_id, ts, name, url).
CREATE TABLE IF NOT EXISTS files (
    channel_id  TEXT NOT NULL,
    ts          TEXT NOT NULL,
    name        TEXT NOT NULL DEFAULT '',
    url         TEXT NOT NULL DEFAULT '',
    mimetype    TEXT NOT NULL DEFAULT '',
    thumb_url   TEXT NOT NULL DEFAULT '',
    is_snippet  INTEGER NOT NULL DEFAULT 0,
    ingested_at INTEGER NOT NULL DEFAULT (strftime('%s','now')),
    PRIMARY KEY (channel_id, ts, name, url)
);
CREATE INDEX IF NOT EXISTS idx_files_msg ON files(channel_id, ts);
