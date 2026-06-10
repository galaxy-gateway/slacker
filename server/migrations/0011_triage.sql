-- Per-message triage state (#83, Phase 8). A side table (not columns on messages): triage is agent
-- state, not Slack state, and retention/forget_thread must be able to wipe message rows without
-- losing the judgement history. One current decision per message (upsert on the PK). status is one
-- of irrelevant | handled | needs_action | delegated | watching (validated in models.rs before
-- write). goal_id is the goal that justified the call (NULL = general). decided_by is the agent /
-- session label (Phase 9 attribution fills it). decided_at is epoch seconds, per repo convention.
CREATE TABLE IF NOT EXISTS message_triage (
    channel_id  TEXT NOT NULL,
    ts          TEXT NOT NULL,
    status      TEXT NOT NULL,
    goal_id     INTEGER,
    reason      TEXT NOT NULL DEFAULT '',
    decided_by  TEXT NOT NULL DEFAULT '',
    decided_at  INTEGER NOT NULL DEFAULT (strftime('%s','now')),
    PRIMARY KEY (channel_id, ts)
);
CREATE INDEX IF NOT EXISTS idx_triage_status ON message_triage(status);
