-- Approval queue (#89, Phase 9). Queued writes park in outbound_actions with status 'queued' and
-- carry their full write args so approval can execute the exact proposed action later. New
-- statuses: queued | rejected | expired | canceled (alongside proposed/dry_run/sent/blocked/failed).
-- db::open tolerates the duplicate-column error ADD COLUMN raises on subsequent boots (0005 pattern).
ALTER TABLE outbound_actions ADD COLUMN args_json TEXT NOT NULL DEFAULT '';
CREATE INDEX IF NOT EXISTS idx_outbound_status ON outbound_actions(status);
