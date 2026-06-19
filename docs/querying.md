# Querying the database directly

Slacker stores everything in one SQLite file. You can inspect it with the `sqlite3` CLI without
going through the daemon or MCP server. The daemon writes in **WAL** mode, so reads are safe while
it runs.

## Open it

```bash
slacker-daemon db          # interactive sqlite3 shell, read-only (recommended)
slacker-daemon db --write  # read-write (manual writes can break alert/safety state)
```

The `db` subcommand resolves the DB path the same way the daemon does (honors `SLACKER_DB`) and
execs the `sqlite3` CLI on it. Read-only by default because the daemon is the **only** writer — a
stray manual `UPDATE`/`DELETE` can corrupt alert or safety invariants. Any extra args after `db`
pass straight through to `sqlite3`, so the one-liner form works too:

```bash
slacker-daemon db "select count(*) from messages;"
```

Or open the file directly without the subcommand:

```bash
sqlite3 ~/.local/share/slacker/slacker.db
```

`make db-stats` prints row counts; `make db-path` prints the path (honors a custom `SLACKER_DB`).

Useful one-liner form (query from the shell, no interactive session):

```bash
sqlite3 ~/.local/share/slacker/slacker.db "select count(*) from messages;"
```

### Nicer output

Inside the `sqlite3` prompt:

```sql
.mode box      -- or .mode column / .mode json / .mode csv
.headers on
.timer on
```

Put these in `~/.sqliterc` to make them the default.

## Schema cheat-sheet

```
.tables                 -- list tables
.schema messages        -- show a table's DDL
```

| Table | Key columns | Notes |
|-------|-------------|-------|
| `channels` | `id`, `name`, `workspace`, `last_seen` | `last_seen` = unix epoch seconds |
| `messages` | `channel_id`, `ts`, `user`, `text`, `thread_ts`, `permalink`, `ingested_at` | `UNIQUE(channel_id, ts)`; `thread_ts` set on replies |
| `reactions` | `channel_id`, `ts`, `emoji`, `user`, `count` | PK = `(channel_id, ts, emoji, user)` |
| `alert_rules` | `kind`, `pattern`, `channel_filter`, `enabled` | `kind` ∈ keyword/regex/mention/channel/reaction |
| `alerts` | `rule_id`, `channel_id`, `ts`, `summary`, `matched_at`, `acknowledged` | `matched_at` = unix epoch seconds |
| `messages_fts` | `text` (FTS5 virtual table) | full-text index over `messages.text`, kept in sync by triggers; query with `MATCH`. Falls back to `LIKE` if FTS5 is unavailable |
| `settings` | `key`, `value` | key/value; `write_config` holds the write policy as JSON (#22); `triage_cursor:<agent>` rows hold each agent's drained-up-to `ingested_at` watermark (#87) |
| `outbound_actions` | `action`, `channel`, `text`, `status`, `reason`, `agent`, `session_id`, `created_at` | append-only audit log of write attempts (proposed/dry_run/sent/blocked); `agent`/`session_id` say who (#88, empty pre-attribution) |

### Timestamp notes

- `messages.ts` is Slack's message id — a unix timestamp **string** with microseconds
  (e.g. `1717600001.002`). It is also the thread root id (`thread_ts`). Sort chronologically with
  `ORDER BY ts` (lexicographic order matches time order here).
- `ingested_at`, `matched_at`, `last_seen` are integer epoch **seconds** (when Slacker saw it, not
  when it was posted). Convert: `datetime(ingested_at, 'unixepoch', 'localtime')`.

## Example queries

### List channels, most recently seen first
```sql
SELECT id, name, datetime(last_seen,'unixepoch','localtime') AS seen
FROM channels ORDER BY last_seen DESC;
```

### Recent messages in a channel (by name)
```sql
SELECT datetime(ingested_at,'unixepoch','localtime') AS seen, user, text
FROM messages
WHERE channel_id = (SELECT id FROM channels WHERE name = 'general')
ORDER BY ts DESC LIMIT 50;
```

### Full thread (root + replies)
```sql
SELECT ts, user, text
FROM messages
WHERE channel_id = 'C123' AND (thread_ts = '1717600001.002' OR ts = '1717600001.002')
ORDER BY ts ASC;
```

### Search message text
```sql
-- substring (always works)
SELECT channel_id, user, text FROM messages WHERE text LIKE '%deploy%' ORDER BY ts DESC LIMIT 50;

-- full-text (FTS5; prefix match, ranked) — same index the MCP search_messages tool uses
SELECT m.channel_id, m.user, m.text
FROM messages m JOIN messages_fts f ON f.rowid = m.id
WHERE f.text MATCH 'deploy*' ORDER BY rank LIMIT 50;
```

### Messages mentioning someone
```sql
SELECT channel_id, user, text FROM messages WHERE text LIKE '%@cody%' ORDER BY ts DESC;
```

### Fired alerts, newest first
```sql
SELECT datetime(matched_at,'unixepoch','localtime') AS at, channel_id, summary, acknowledged
FROM alerts ORDER BY matched_at DESC LIMIT 50;
```

### Reactions on a message
```sql
SELECT emoji, count FROM reactions
WHERE channel_id = 'C123' AND ts = '1717600001.002'
ORDER BY count DESC;
```

### Most active channels (by stored message count)
```sql
SELECT c.name, COUNT(*) AS msgs
FROM messages m JOIN channels c ON c.id = m.channel_id
GROUP BY m.channel_id ORDER BY msgs DESC;
```

### Ingest activity in the last hour
```sql
SELECT COUNT(*) FROM messages
WHERE ingested_at >= strftime('%s','now') - 3600;
```

### Active alert rules
```sql
SELECT id, kind, pattern, channel_filter FROM alert_rules WHERE enabled = 1;
```

## Exporting

```bash
# CSV dump of a channel
sqlite3 -header -csv ~/.local/share/slacker/slacker.db \
  "SELECT ts,user,text FROM messages WHERE channel_id='C123' ORDER BY ts;" > general.csv

# JSON
sqlite3 ~/.local/share/slacker/slacker.db \
  ".mode json" "SELECT * FROM alerts ORDER BY matched_at DESC LIMIT 20;"
```

## Acknowledging alerts manually

The MCP `list_alerts` tool can filter unacknowledged. To mark some acked by hand:

```sql
UPDATE alerts SET acknowledged = 1 WHERE id IN (1,2,3);
```

> Writing to the DB by hand is fine for `alerts.acknowledged` and `alert_rules`. Avoid hand-editing
> `messages`/`reactions` — the daemon owns those and upserts on re-scrape.
