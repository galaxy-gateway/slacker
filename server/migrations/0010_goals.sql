-- Goal registry (#82, Phase 8). A workspace-global list of what the user/agent is trying to
-- accomplish — the yardstick triage and goal-scoped rules measure relevance against. Deliberately
-- dumb: no pattern/auto-matching (semantic judgment is the agent's job). priority mirrors the issue
-- p-labels (0 = highest). ts columns are epoch seconds, per repo convention.
CREATE TABLE IF NOT EXISTS goals (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    priority    INTEGER NOT NULL DEFAULT 2,
    enabled     INTEGER NOT NULL DEFAULT 1,
    created_at  INTEGER NOT NULL DEFAULT (strftime('%s','now')),
    updated_at  INTEGER NOT NULL DEFAULT (strftime('%s','now'))
);
CREATE INDEX IF NOT EXISTS idx_goals_enabled ON goals(enabled, priority);
