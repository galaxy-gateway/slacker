-- Write-as-user safety substrate (#22). No sending happens here — these tables hold the policy
-- config and the audit trail that every write attempt (#23/#24) must pass through.

-- Generic key/value settings (write_config is stored here as JSON under key 'write_config').
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Append-only audit log of every outbound write attempt, whatever its outcome.
CREATE TABLE IF NOT EXISTS outbound_actions (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    action     TEXT NOT NULL,                 -- send_message | reply_in_thread | add_reaction | ...
    channel    TEXT,
    text       TEXT,
    status     TEXT NOT NULL,                 -- proposed | dry_run | sent | blocked
    reason     TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT (strftime('%s','now'))
);
CREATE INDEX IF NOT EXISTS idx_outbound_time ON outbound_actions(created_at);
