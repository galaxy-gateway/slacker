-- Thread registry (#30). Promotes threads to first-class rows instead of deriving them on the fly
-- from messages sharing a thread_ts. The daemon refreshes a row whenever a thread frame (or a
-- channel message carrying a thread_ts) arrives, recomputing the rollup from the authoritative
-- messages table. The subscribed flag drives auto-follow and headless re-scrape (#31/#32). The
-- first_seen and last_updated columns support new-since-seen thread state (#33).
-- NOTE: the migration loader splits on the semicolon, so comments here must contain none.
CREATE TABLE IF NOT EXISTS threads (
    channel_id   TEXT NOT NULL,
    root_ts      TEXT NOT NULL,
    reply_count  INTEGER NOT NULL DEFAULT 0,    -- replies only (rows with thread_ts = root_ts)
    last_ts      TEXT NOT NULL DEFAULT '',      -- newest ts among root + replies
    participants TEXT NOT NULL DEFAULT '',      -- comma-joined distinct users (root + replies)
    root_text    TEXT NOT NULL DEFAULT '',
    subscribed   INTEGER NOT NULL DEFAULT 0,
    first_seen   INTEGER NOT NULL DEFAULT (strftime('%s','now')),
    last_updated INTEGER NOT NULL DEFAULT (strftime('%s','now')),
    PRIMARY KEY (channel_id, root_ts)
);
CREATE INDEX IF NOT EXISTS idx_threads_subscribed ON threads(subscribed);
CREATE INDEX IF NOT EXISTS idx_threads_activity ON threads(channel_id, last_ts);
