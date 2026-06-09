-- Mute-forward (#55): stop a noisy thread or channel from growing the store at all — the negative
-- of subscribed. Muted targets are skipped on ingest and excluded from the re-scrape sweep. Existing
-- rows are kept (use forget to delete). Additive columns, so the loader tolerates re-running these.
ALTER TABLE threads ADD COLUMN muted INTEGER NOT NULL DEFAULT 0;
ALTER TABLE channels ADD COLUMN muted INTEGER NOT NULL DEFAULT 0;
