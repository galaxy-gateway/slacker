-- Agent decision log (#84, Phase 8). Append-only history of WHY the agent acted — distinct from
-- message_triage (current state, one row per message), outbound_actions (what was sent), and
-- data_actions (local data ops). Many rows per message. Never updated; retention leaves it alone by
-- default, so judgement survives even when the underlying message is wiped (forget_thread).
CREATE TABLE IF NOT EXISTS agent_decisions (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id  TEXT NOT NULL,
    ts          TEXT NOT NULL,
    goal_id     INTEGER,
    action      TEXT NOT NULL,   -- triaged_irrelevant | triaged_handled | untriaged | replied | reacted | escalated | ...
    reason      TEXT NOT NULL DEFAULT '',
    decided_by  TEXT NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL DEFAULT (strftime('%s','now'))
);
CREATE INDEX IF NOT EXISTS idx_decisions_msg ON agent_decisions(channel_id, ts);
CREATE INDEX IF NOT EXISTS idx_decisions_time ON agent_decisions(id);
