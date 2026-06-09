-- Local data governance (#53). Soft exclude (#54): hide a thread from default MCP reads without
-- deleting it. Reversible. Additive column, so the loader tolerates re-running this ADD COLUMN.
ALTER TABLE threads ADD COLUMN excluded INTEGER NOT NULL DEFAULT 0;

-- Audit log for local data-governance actions (exclude, mute, purge). Kept separate from
-- outbound_actions, which audits Slack writes — governance actions never touch Slack.
CREATE TABLE IF NOT EXISTS data_actions (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    action     TEXT NOT NULL,
    scope      TEXT NOT NULL DEFAULT '',
    channel_id TEXT,
    target     TEXT,
    detail     TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT (strftime('%s','now'))
);
CREATE INDEX IF NOT EXISTS idx_data_actions_time ON data_actions(created_at);
