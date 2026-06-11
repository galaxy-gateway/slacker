-- Agent attribution (#88, Phase 9). Stamp WHO produced each audit row: the friendly agent name
-- (SLACKER_AGENT_NAME, empty if unset) and the per-process session id (mcp-<pid>-<epoch>).
-- Pre-attribution rows keep the empty default - no backfill. message_triage.decided_by and
-- agent_decisions.decided_by already exist and get filled from the same identity at insert time.
-- SQLite has no ADD COLUMN IF NOT EXISTS; db::open tolerates the duplicate-column error these
-- raise on subsequent boots (same pattern as 0005).
ALTER TABLE outbound_actions ADD COLUMN agent TEXT NOT NULL DEFAULT '';
ALTER TABLE outbound_actions ADD COLUMN session_id TEXT NOT NULL DEFAULT '';
ALTER TABLE data_actions ADD COLUMN agent TEXT NOT NULL DEFAULT '';
ALTER TABLE data_actions ADD COLUMN session_id TEXT NOT NULL DEFAULT '';
