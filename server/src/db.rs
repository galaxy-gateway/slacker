//! SQLite access layer (sqlx, WAL mode). Daemon writes; MCP reads. Same file, concurrent.

use anyhow::Result;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Pool, Sqlite};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::models::{
    Alert, AlertRule, Channel, ChannelSummary, Message, OutboundAction, ReactedMessage, ThreadInfo,
    UserCount, WriteConfig,
};

pub type Db = Pool<Sqlite>;

/// Whether the FTS5 index built successfully. If false, `search` falls back to `LIKE`.
static FTS_OK: AtomicBool = AtomicBool::new(false);

/// True if full-text search (FTS5) is available for this process.
pub fn fts_available() -> bool {
    FTS_OK.load(Ordering::Relaxed)
}

/// Pagination + time-window options shared by the read queries (#12).
/// Cursor/`before`/`after` filter on message `ts` (Slack message time, lexicographically sortable);
/// `since` filters on `ingested_at` (epoch seconds, when Slacker saw it).
#[derive(Clone, Default)]
pub struct Page {
    pub limit: i64,
    pub cursor: Option<String>, // exclusive upper bound on ts, for DESC paging
    pub before: Option<String>, // exclusive: ts < before
    pub after: Option<String>,  // exclusive: ts > after
    pub since: Option<i64>,     // ingested_at >= since
}

impl Page {
    pub fn with_limit(limit: i64) -> Self {
        Page {
            limit,
            ..Default::default()
        }
    }
}

/// Open (create if missing) the SQLite pool in WAL mode and apply the schema.
pub async fn open(path: &std::path::Path) -> Result<Db> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(opts)
        .await?;

    // sqlx's sqlite driver executes one statement per call, so split the schema on ';'.
    // Plain-DDL migrations (no trigger bodies) load through this loop.
    for sql in [
        include_str!("../migrations/0001_init.sql"),
        include_str!("../migrations/0003_write.sql"),
        include_str!("../migrations/0004_threads.sql"),
    ] {
        for stmt in sql.split(';') {
            let s = stmt.trim();
            if !s.is_empty() {
                sqlx::query(s).execute(&pool).await?;
            }
        }
    }
    ensure_fts(&pool).await;
    Ok(pool)
}

/// Build the FTS5 index + sync triggers (#11). Tolerant: if FTS5 is unavailable in this SQLite
/// build, log and leave `FTS_OK = false` so search falls back to `LIKE`. Trigger bodies contain
/// ';', so this runs via `raw_sql`, not the split-on-';' loader.
async fn ensure_fts(pool: &Db) {
    let sql = include_str!("../migrations/0002_fts.sql");
    if let Err(e) = sqlx::raw_sql(sql).execute(pool).await {
        tracing::warn!(error = %e, "FTS5 unavailable — search will use LIKE fallback");
        FTS_OK.store(false, Ordering::Relaxed);
        return;
    }
    // Backfill the index from existing rows the first time (triggers cover everything after).
    let indexed: i64 = sqlx::query_scalar("SELECT count(*) FROM messages_fts")
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    if indexed == 0 && total > 0 {
        let _ = sqlx::query("INSERT INTO messages_fts(messages_fts) VALUES ('rebuild')")
            .execute(pool)
            .await;
    }
    FTS_OK.store(true, Ordering::Relaxed);
}

/// Turn a free-text query into an FTS5 MATCH string: alnum tokens, each prefix-matched
/// (`deploy*`), implicitly ANDed. Returns None if nothing usable remains (caller uses LIKE).
fn fts_match(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .map(|t| {
            t.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .map(|t| format!("{t}*"))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

// ---- writes (daemon) ----

pub async fn upsert_channel(db: &Db, id: &str, name: &str, workspace: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO channels (id, name, workspace, last_seen)
         VALUES (?1, ?2, ?3, strftime('%s','now'))
         ON CONFLICT(id) DO UPDATE SET
            name = CASE WHEN excluded.name <> '' THEN excluded.name ELSE channels.name END,
            workspace = CASE WHEN excluded.workspace <> '' THEN excluded.workspace ELSE channels.workspace END,
            last_seen = excluded.last_seen",
    )
    .bind(id)
    .bind(name)
    .bind(workspace)
    .execute(db)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert_message(
    db: &Db,
    channel_id: &str,
    ts: &str,
    user: &str,
    text: &str,
    thread_ts: Option<&str>,
    permalink: Option<&str>,
    raw_json: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO messages (channel_id, ts, user, text, thread_ts, permalink, raw_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(channel_id, ts) DO UPDATE SET
            user = excluded.user,
            text = excluded.text,
            thread_ts = COALESCE(excluded.thread_ts, messages.thread_ts),
            permalink = COALESCE(excluded.permalink, messages.permalink)",
    )
    .bind(channel_id)
    .bind(ts)
    .bind(user)
    .bind(text)
    .bind(thread_ts)
    .bind(permalink)
    .bind(raw_json)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn upsert_reaction(
    db: &Db,
    channel_id: &str,
    ts: &str,
    emoji: &str,
    user: &str,
    count: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO reactions (channel_id, ts, emoji, user, count)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(channel_id, ts, emoji, user) DO UPDATE SET count = excluded.count",
    )
    .bind(channel_id)
    .bind(ts)
    .bind(emoji)
    .bind(user)
    .bind(count)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn insert_alert(
    db: &Db,
    rule_id: Option<i64>,
    channel_id: &str,
    ts: &str,
    summary: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO alerts (rule_id, channel_id, ts, summary) VALUES (?1, ?2, ?3, ?4)")
        .bind(rule_id)
        .bind(channel_id)
        .bind(ts)
        .bind(summary)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn replace_rules(db: &Db, rules: &[AlertRule]) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM alert_rules")
        .execute(&mut *tx)
        .await?;
    for r in rules {
        sqlx::query(
            "INSERT INTO alert_rules (kind, pattern, channel_filter, enabled)
             VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(&r.kind)
        .bind(&r.pattern)
        .bind(&r.channel_filter)
        .bind(r.enabled)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn load_rules(db: &Db) -> Result<Vec<AlertRule>> {
    let rules = sqlx::query_as::<_, AlertRule>(
        "SELECT id, kind, pattern, channel_filter, enabled FROM alert_rules WHERE enabled = 1",
    )
    .fetch_all(db)
    .await?;
    Ok(rules)
}

// ---- reads (MCP) ----

/// Resolve a user-supplied channel string (id or name) to a channel id.
pub async fn resolve_channel(db: &Db, needle: &str) -> Result<Option<String>> {
    if let Some(c) = sqlx::query_as::<_, Channel>(
        "SELECT id, name, workspace, last_seen FROM channels WHERE id = ?1 OR name = ?1 LIMIT 1",
    )
    .bind(needle)
    .fetch_optional(db)
    .await?
    {
        return Ok(Some(c.id));
    }
    // Fall back to any channel referenced by messages (covers names we never stored).
    let id: Option<(String,)> =
        sqlx::query_as("SELECT DISTINCT channel_id FROM messages WHERE channel_id = ?1 LIMIT 1")
            .bind(needle)
            .fetch_optional(db)
            .await?;
    Ok(id.map(|t| t.0))
}

pub async fn list_channels(db: &Db) -> Result<Vec<Channel>> {
    Ok(sqlx::query_as::<_, Channel>(
        "SELECT id, name, workspace, last_seen FROM channels ORDER BY last_seen DESC",
    )
    .fetch_all(db)
    .await?)
}

pub async fn channel_history(db: &Db, channel_id: &str, page: &Page) -> Result<Vec<Message>> {
    // NULL-guarded optional filters keep one prepared statement for every combination.
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE channel_id = ?1
           AND ingested_at >= ?2
           AND (?3 IS NULL OR ts < ?3)
           AND (?4 IS NULL OR ts < ?4)
           AND (?5 IS NULL OR ts > ?5)
         ORDER BY ts DESC LIMIT ?6",
    )
    .bind(channel_id)
    .bind(page.since.unwrap_or(0))
    .bind(&page.cursor)
    .bind(&page.before)
    .bind(&page.after)
    .bind(page.limit)
    .fetch_all(db)
    .await?)
}

pub async fn thread(db: &Db, channel_id: &str, thread_ts: &str) -> Result<Vec<Message>> {
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE channel_id = ?1 AND (thread_ts = ?2 OR ts = ?2)
         ORDER BY ts ASC",
    )
    .bind(channel_id)
    .bind(thread_ts)
    .fetch_all(db)
    .await?)
}

pub async fn search(
    db: &Db,
    query: &str,
    channel_id: Option<&str>,
    page: &Page,
) -> Result<Vec<Message>> {
    // Prefer FTS5 (ranked, tokenized). Fall back to LIKE if FTS is unavailable or the query has
    // no usable tokens. Both honor channel + pagination/time filters.
    if fts_available() {
        if let Some(m) = fts_match(query) {
            return Ok(sqlx::query_as::<_, Message>(
                "SELECT m.id, m.channel_id, m.ts, m.user, m.text, m.thread_ts, m.permalink, m.ingested_at
                 FROM messages m
                 JOIN messages_fts f ON f.rowid = m.id
                 WHERE f.text MATCH ?1
                   AND (?2 IS NULL OR m.channel_id = ?2)
                   AND m.ingested_at >= ?3
                   AND (?4 IS NULL OR m.ts < ?4)
                   AND (?5 IS NULL OR m.ts < ?5)
                   AND (?6 IS NULL OR m.ts > ?6)
                 ORDER BY m.ts DESC LIMIT ?7",
            )
            .bind(m)
            .bind(channel_id)
            .bind(page.since.unwrap_or(0))
            .bind(&page.cursor)
            .bind(&page.before)
            .bind(&page.after)
            .bind(page.limit)
            .fetch_all(db)
            .await?);
        }
    }
    let like = format!("%{}%", query);
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE text LIKE ?1
           AND (?2 IS NULL OR channel_id = ?2)
           AND ingested_at >= ?3
           AND (?4 IS NULL OR ts < ?4)
           AND (?5 IS NULL OR ts < ?5)
           AND (?6 IS NULL OR ts > ?6)
         ORDER BY ts DESC LIMIT ?7",
    )
    .bind(like)
    .bind(channel_id)
    .bind(page.since.unwrap_or(0))
    .bind(&page.cursor)
    .bind(&page.before)
    .bind(&page.after)
    .bind(page.limit)
    .fetch_all(db)
    .await?)
}

pub async fn list_alerts(db: &Db, since: Option<i64>, unacked_only: bool) -> Result<Vec<Alert>> {
    Ok(sqlx::query_as::<_, Alert>(
        "SELECT id, rule_id, channel_id, ts, summary, matched_at, acknowledged
         FROM alerts
         WHERE matched_at >= ?1 AND (?2 = 0 OR acknowledged = 0)
         ORDER BY matched_at DESC LIMIT 200",
    )
    .bind(since.unwrap_or(0))
    .bind(if unacked_only { 1 } else { 0 })
    .fetch_all(db)
    .await?)
}

pub async fn recent_activity(db: &Db, since: Option<i64>, limit: i64) -> Result<Vec<Message>> {
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages WHERE ingested_at >= ?1 ORDER BY ingested_at DESC LIMIT ?2",
    )
    .bind(since.unwrap_or(0))
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// Threads in a channel (#13), most-recently-active first. Replies share `thread_ts`; the root's
/// text is pulled via a correlated subquery.
pub async fn list_threads(db: &Db, channel_id: &str, limit: i64) -> Result<Vec<ThreadInfo>> {
    Ok(sqlx::query_as::<_, ThreadInfo>(
        "SELECT thread_ts AS root_ts,
                COUNT(*) AS reply_count,
                MAX(ts) AS last_ts,
                GROUP_CONCAT(DISTINCT user) AS participants,
                (SELECT text FROM messages r
                  WHERE r.channel_id = ?1 AND r.ts = m.thread_ts) AS root_text
         FROM messages m
         WHERE channel_id = ?1 AND thread_ts IS NOT NULL
         GROUP BY thread_ts
         ORDER BY last_ts DESC LIMIT ?2",
    )
    .bind(channel_id)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// Refresh (upsert) a thread's registry row (#30) from the authoritative `messages` table. Called
/// whenever a thread frame or a channel message carrying a `thread_ts` lands, so the rollup stays
/// correct even when a scrape only captured part of a thread. Preserves `subscribed`/`first_seen`.
pub async fn refresh_thread(db: &Db, channel_id: &str, root_ts: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO threads
            (channel_id, root_ts, reply_count, last_ts, participants, root_text, last_updated)
         SELECT ?1, ?2,
            (SELECT COUNT(*) FROM messages
              WHERE channel_id = ?1 AND thread_ts = ?2),
            (SELECT COALESCE(MAX(ts), '') FROM messages
              WHERE channel_id = ?1 AND (ts = ?2 OR thread_ts = ?2)),
            (SELECT COALESCE(GROUP_CONCAT(DISTINCT user), '') FROM messages
              WHERE channel_id = ?1 AND (ts = ?2 OR thread_ts = ?2)),
            (SELECT COALESCE(text, '') FROM messages
              WHERE channel_id = ?1 AND ts = ?2),
            strftime('%s','now')
         ON CONFLICT(channel_id, root_ts) DO UPDATE SET
            reply_count  = excluded.reply_count,
            last_ts      = excluded.last_ts,
            participants = excluded.participants,
            root_text    = excluded.root_text,
            last_updated = excluded.last_updated",
    )
    .bind(channel_id)
    .bind(root_ts)
    .execute(db)
    .await?;
    Ok(())
}

/// Subscribe/unsubscribe a thread (#30/#31). Inserts a minimal registry row if the thread has not
/// been seen yet (e.g. auto-follow firing before the pane was scraped); a later `refresh_thread`
/// fills in the rollup.
pub async fn set_thread_subscribed(
    db: &Db,
    channel_id: &str,
    root_ts: &str,
    subscribed: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO threads (channel_id, root_ts, subscribed)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(channel_id, root_ts) DO UPDATE SET subscribed = excluded.subscribed",
    )
    .bind(channel_id)
    .bind(root_ts)
    .bind(subscribed)
    .execute(db)
    .await?;
    Ok(())
}

/// Registry-backed thread list (#30), most-recently-active first. Optionally restrict to a channel.
pub async fn thread_registry(
    db: &Db,
    channel_id: Option<&str>,
    limit: i64,
) -> Result<Vec<crate::models::Thread>> {
    Ok(sqlx::query_as::<_, crate::models::Thread>(
        "SELECT channel_id, root_ts, reply_count, last_ts, participants, root_text,
                subscribed, first_seen, last_updated
         FROM threads
         WHERE (?1 IS NULL OR channel_id = ?1)
         ORDER BY last_ts DESC LIMIT ?2",
    )
    .bind(channel_id)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// Subscribed threads (#31/#32): the re-scrape work-list for the extension.
pub async fn subscribed_threads(db: &Db) -> Result<Vec<crate::models::Thread>> {
    Ok(sqlx::query_as::<_, crate::models::Thread>(
        "SELECT channel_id, root_ts, reply_count, last_ts, participants, root_text,
                subscribed, first_seen, last_updated
         FROM threads
         WHERE subscribed = 1
         ORDER BY last_ts DESC",
    )
    .fetch_all(db)
    .await?)
}

/// Structured channel summary (#14): counts, span, threads, top participants.
pub async fn channel_summary(
    db: &Db,
    channel_id: &str,
    since: Option<i64>,
) -> Result<ChannelSummary> {
    let since = since.unwrap_or(0);
    let (message_count, participant_count, first_ts, last_ts): (
        i64,
        i64,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(DISTINCT user), MIN(ts), MAX(ts)
             FROM messages WHERE channel_id = ?1 AND ingested_at >= ?2",
    )
    .bind(channel_id)
    .bind(since)
    .fetch_one(db)
    .await?;

    let thread_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT thread_ts) FROM messages
         WHERE channel_id = ?1 AND thread_ts IS NOT NULL AND ingested_at >= ?2",
    )
    .bind(channel_id)
    .bind(since)
    .fetch_one(db)
    .await?;

    let top_participants = sqlx::query_as::<_, UserCount>(
        "SELECT user, COUNT(*) AS count FROM messages
         WHERE channel_id = ?1 AND ingested_at >= ?2 AND user <> ''
         GROUP BY user ORDER BY count DESC LIMIT 5",
    )
    .bind(channel_id)
    .bind(since)
    .fetch_all(db)
    .await?;

    Ok(ChannelSummary {
        channel_id: channel_id.to_string(),
        message_count,
        participant_count,
        thread_count,
        first_ts,
        last_ts,
        top_participants,
    })
}

/// A user's messages across all channels (#15), newest first, with pagination/time filters.
pub async fn user_activity(db: &Db, user: &str, page: &Page) -> Result<Vec<Message>> {
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE user = ?1
           AND ingested_at >= ?2
           AND (?3 IS NULL OR ts < ?3)
           AND (?4 IS NULL OR ts < ?4)
           AND (?5 IS NULL OR ts > ?5)
         ORDER BY ts DESC LIMIT ?6",
    )
    .bind(user)
    .bind(page.since.unwrap_or(0))
    .bind(&page.cursor)
    .bind(&page.before)
    .bind(&page.after)
    .bind(page.limit)
    .fetch_all(db)
    .await?)
}

/// Messages mentioning `needle` (#16). Matches `@needle` or bare `needle` substrings.
pub async fn mentions(db: &Db, needle: &str, page: &Page) -> Result<Vec<Message>> {
    let like = format!("%{}%", needle.trim_start_matches('@'));
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE text LIKE ?1
           AND ingested_at >= ?2
           AND (?3 IS NULL OR ts < ?3)
         ORDER BY ts DESC LIMIT ?4",
    )
    .bind(like)
    .bind(page.since.unwrap_or(0))
    .bind(&page.cursor)
    .bind(page.limit)
    .fetch_all(db)
    .await?)
}

// ---- write-as-user safety (#22) ----

/// Load the write policy from `settings`, or defaults if unset/corrupt.
pub async fn get_write_config(db: &Db) -> Result<WriteConfig> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'write_config'")
            .fetch_optional(db)
            .await?;
    Ok(raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

/// Persist the write policy.
pub async fn set_write_config(db: &Db, cfg: &WriteConfig) -> Result<()> {
    let value = serde_json::to_string(cfg)?;
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES ('write_config', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(value)
    .execute(db)
    .await?;
    Ok(())
}

/// Count non-blocked write attempts in the trailing `window_secs` (for rate limiting).
pub async fn count_recent_writes(db: &Db, window_secs: i64) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbound_actions
         WHERE status NOT IN ('blocked','failed') AND created_at >= strftime('%s','now') - ?1",
    )
    .bind(window_secs)
    .fetch_one(db)
    .await?)
}

/// Record an outbound write attempt in the audit log.
pub async fn record_outbound(
    db: &Db,
    action: &str,
    channel: Option<&str>,
    text: Option<&str>,
    status: &str,
    reason: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO outbound_actions (action, channel, text, status, reason)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(action)
    .bind(channel)
    .bind(text)
    .bind(status)
    .bind(reason)
    .execute(db)
    .await?;
    Ok(())
}

/// Recent audit-log entries, newest first.
pub async fn list_outbound(db: &Db, limit: i64) -> Result<Vec<OutboundAction>> {
    Ok(sqlx::query_as::<_, OutboundAction>(
        "SELECT id, action, channel, text, status, reason, created_at
         FROM outbound_actions ORDER BY created_at DESC, id DESC LIMIT ?1",
    )
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// Top-reacted messages (#16), optionally scoped to a channel, by summed reaction count.
pub async fn top_reactions(
    db: &Db,
    channel_id: Option<&str>,
    limit: i64,
) -> Result<Vec<ReactedMessage>> {
    Ok(sqlx::query_as::<_, ReactedMessage>(
        "SELECT m.channel_id, m.ts, m.user, m.text, COALESCE(SUM(r.count), 0) AS total_reactions
         FROM messages m
         JOIN reactions r ON r.channel_id = m.channel_id AND r.ts = m.ts
         WHERE (?1 IS NULL OR m.channel_id = ?1)
         GROUP BY m.channel_id, m.ts
         ORDER BY total_reactions DESC LIMIT ?2",
    )
    .bind(channel_id)
    .bind(limit)
    .fetch_all(db)
    .await?)
}
