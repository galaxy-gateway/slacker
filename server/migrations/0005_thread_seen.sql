-- Thread seen-marker (#33). Records the newest reply ts an agent has acknowledged for a thread, so
-- new-since-seen reply counts can be computed. Additive column on the threads registry (#30).
-- SQLite has no ADD COLUMN IF NOT EXISTS, and the loader re-runs every migration on each startup,
-- so db::open tolerates the duplicate-column error this raises on subsequent boots.
ALTER TABLE threads ADD COLUMN last_seen_ts TEXT NOT NULL DEFAULT '';
