//! SQLite access layer (sqlx, WAL mode). Daemon writes; MCP reads. Same file, concurrent.

use anyhow::Result;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Pool, Sqlite};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::models::{
    AgentDecision, Alert, AlertRule, Channel, ChannelSummary, Goal, Message, MessageTriage,
    OutboundAction, ReactedMessage, ThreadInfo, UserCount, WriteConfig,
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
    pub include_triaged: bool,  // #85: include irrelevant/handled (default false hides them)
    pub triage_status: Option<String>, // #85: return ONLY this triage status when set
}

/// SQL WHERE fragment (leading AND) that hides triaged-away messages by default (#85). `tbl` is the
/// messages table or alias to correlate against; `inc` is the bind index of include_triaged (i64
/// 0/1) and `st` of triage_status (nullable text). With triage_status set it filters to exactly that
/// status; otherwise `irrelevant`/`handled` are excluded unless include_triaged = 1.
fn triage_clause(tbl: &str, inc: usize, st: usize) -> String {
    triage_clause_on(&format!("{tbl}.channel_id"), &format!("{tbl}.ts"), inc, st)
}

/// Like `triage_clause` but correlates against an explicit (channel, ts) column pair. Used where the
/// message key is not literally `<tbl>.ts` — e.g. the `threads` registry, whose root message is keyed
/// by `root_ts` (#85: a thread whose root is triaged irrelevant/handled drops out of list_threads).
///
/// Semantics (#85): with `triage_status` set, return ONLY that status — and that overrides the
/// default irrelevant/handled hide, so `triage_status=irrelevant` actually surfaces swept messages
/// for review. Otherwise irrelevant/handled are hidden unless `include_triaged` = 1.
fn triage_clause_on(chan: &str, ts: &str, inc: usize, st: usize) -> String {
    format!(
        " AND (?{st} IS NOT NULL OR ?{inc} = 1 OR NOT EXISTS (SELECT 1 FROM message_triage _mt \
            WHERE _mt.channel_id = {chan} AND _mt.ts = {ts} \
            AND _mt.status IN ('irrelevant','handled'))) \
          AND (?{st} IS NULL OR EXISTS (SELECT 1 FROM message_triage _ms \
            WHERE _ms.channel_id = {chan} AND _ms.ts = {ts} \
            AND _ms.status = ?{st}))"
    )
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
        include_str!("../migrations/0005_thread_seen.sql"),
        include_str!("../migrations/0006_files.sql"),
        include_str!("../migrations/0007_file_local.sql"),
        include_str!("../migrations/0008_governance.sql"),
        include_str!("../migrations/0009_mute.sql"),
        include_str!("../migrations/0010_goals.sql"),
        include_str!("../migrations/0011_triage.sql"),
        include_str!("../migrations/0012_agent_decisions.sql"),
        include_str!("../migrations/0013_attribution.sql"),
        include_str!("../migrations/0014_queue.sql"),
    ] {
        // Strip `--` line comments before splitting on ';' — otherwise a semicolon inside a comment
        // (e.g. "additive column; the loader …") splits a statement mid-way. None of our migrations
        // use string literals containing `--`, so a simple per-line strip is safe.
        let cleaned: String = sql
            .lines()
            .map(|line| match line.find("--") {
                Some(i) => &line[..i],
                None => line,
            })
            .collect::<Vec<_>>()
            .join("\n");
        for stmt in cleaned.split(';') {
            let s = stmt.trim();
            if s.is_empty() {
                continue;
            }
            if let Err(e) = sqlx::query(s).execute(&pool).await {
                // `ALTER ... ADD COLUMN` is not idempotent, but the loader re-runs every migration
                // on each startup. Tolerate the duplicate-column error so additive migrations are
                // safe to replay; surface anything else.
                let msg = e.to_string();
                if s.to_ascii_uppercase().contains("ADD COLUMN") && msg.contains("duplicate column")
                {
                    continue;
                }
                return Err(e.into());
            }
        }
    }
    ensure_fts(&pool).await;
    seed_thread_registry(&pool).await;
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

/// Seed the thread registry (#30) from existing messages so threads ingested before the registry
/// landed still appear in `list_threads`/`get_thread`. Runs every startup but only fills *missing*
/// rows (`ON CONFLICT DO NOTHING`), so it never clobbers `subscribed`/`last_seen_ts`. The daemon's
/// `refresh_thread` keeps rows accurate from here on.
async fn seed_thread_registry(pool: &Db) {
    let _ = sqlx::query(
        "INSERT INTO threads (channel_id, root_ts, reply_count, last_ts, participants, root_text)
         SELECT m.channel_id, m.thread_ts,
                COUNT(*),
                MAX(m.ts),
                COALESCE(GROUP_CONCAT(DISTINCT m.user), ''),
                COALESCE((SELECT text FROM messages r
                           WHERE r.channel_id = m.channel_id AND r.ts = m.thread_ts), '')
         FROM messages m
         WHERE m.thread_ts IS NOT NULL
         GROUP BY m.channel_id, m.thread_ts
         ON CONFLICT(channel_id, root_ts) DO NOTHING",
    )
    .execute(pool)
    .await;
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

/// Upsert one file/snippet attachment for a message (#34). Metadata only.
#[allow(clippy::too_many_arguments)]
pub async fn upsert_file(
    db: &Db,
    channel_id: &str,
    ts: &str,
    name: &str,
    url: &str,
    mimetype: &str,
    thumb_url: &str,
    is_snippet: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO files (channel_id, ts, name, url, mimetype, thumb_url, is_snippet)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(channel_id, ts, name, url) DO UPDATE SET
            mimetype = excluded.mimetype,
            thumb_url = excluded.thumb_url,
            is_snippet = excluded.is_snippet",
    )
    .bind(channel_id)
    .bind(ts)
    .bind(name)
    .bind(url)
    .bind(mimetype)
    .bind(thumb_url)
    .bind(is_snippet)
    .execute(db)
    .await?;
    Ok(())
}

/// Files attached to a message (#34), oldest first. Ready for the #36 MCP tools.
pub async fn files_for(db: &Db, channel_id: &str, ts: &str) -> Result<Vec<crate::models::FileRow>> {
    Ok(sqlx::query_as::<_, crate::models::FileRow>(
        "SELECT channel_id, ts, name, url, mimetype, thumb_url, is_snippet, ingested_at, local_path
         FROM files WHERE channel_id = ?1 AND ts = ?2 ORDER BY ingested_at",
    )
    .bind(channel_id)
    .bind(ts)
    .fetch_all(db)
    .await?)
}

/// All files in a channel (#36), newest first. Powers the `list_files` MCP tool.
pub async fn files_in_channel(
    db: &Db,
    channel_id: &str,
    limit: i64,
) -> Result<Vec<crate::models::FileRow>> {
    Ok(sqlx::query_as::<_, crate::models::FileRow>(
        "SELECT channel_id, ts, name, url, mimetype, thumb_url, is_snippet, ingested_at, local_path
         FROM files WHERE channel_id = ?1 ORDER BY ingested_at DESC LIMIT ?2",
    )
    .bind(channel_id)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// Record where a downloaded file's bytes were written (#35).
pub async fn set_file_local_path(
    db: &Db,
    channel_id: &str,
    ts: &str,
    name: &str,
    url: &str,
    local_path: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE files SET local_path = ?5
         WHERE channel_id = ?1 AND ts = ?2 AND name = ?3 AND url = ?4",
    )
    .bind(channel_id)
    .bind(ts)
    .bind(name)
    .bind(url)
    .bind(local_path)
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
    let sql = format!(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE channel_id = ?1
           AND ingested_at >= ?2
           AND (?3 IS NULL OR ts < ?3)
           AND (?4 IS NULL OR ts < ?4)
           AND (?5 IS NULL OR ts > ?5){}
         ORDER BY ts DESC LIMIT ?6",
        triage_clause("messages", 7, 8)
    );
    Ok(sqlx::query_as::<_, Message>(&sql)
        .bind(channel_id)
        .bind(page.since.unwrap_or(0))
        .bind(&page.cursor)
        .bind(&page.before)
        .bind(&page.after)
        .bind(page.limit)
        .bind(page.include_triaged as i64)
        .bind(&page.triage_status)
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
            // Triage filter (#85) stays a correlated NOT EXISTS so the FTS MATCH still drives the
            // query plan (the join/index is unchanged; the subquery hits the triage PK).
            let sql = format!(
                "SELECT m.id, m.channel_id, m.ts, m.user, m.text, m.thread_ts, m.permalink, m.ingested_at
                 FROM messages m
                 JOIN messages_fts f ON f.rowid = m.id
                 WHERE f.text MATCH ?1
                   AND (?2 IS NULL OR m.channel_id = ?2)
                   AND m.ingested_at >= ?3
                   AND (?4 IS NULL OR m.ts < ?4)
                   AND (?5 IS NULL OR m.ts < ?5)
                   AND (?6 IS NULL OR m.ts > ?6){}
                 ORDER BY m.ts DESC LIMIT ?7",
                triage_clause("m", 8, 9)
            );
            return Ok(sqlx::query_as::<_, Message>(&sql)
                .bind(m)
                .bind(channel_id)
                .bind(page.since.unwrap_or(0))
                .bind(&page.cursor)
                .bind(&page.before)
                .bind(&page.after)
                .bind(page.limit)
                .bind(page.include_triaged as i64)
                .bind(&page.triage_status)
                .fetch_all(db)
                .await?);
        }
    }
    let like = format!("%{}%", query);
    let sql = format!(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE text LIKE ?1
           AND (?2 IS NULL OR channel_id = ?2)
           AND ingested_at >= ?3
           AND (?4 IS NULL OR ts < ?4)
           AND (?5 IS NULL OR ts < ?5)
           AND (?6 IS NULL OR ts > ?6){}
         ORDER BY ts DESC LIMIT ?7",
        triage_clause("messages", 8, 9)
    );
    Ok(sqlx::query_as::<_, Message>(&sql)
        .bind(like)
        .bind(channel_id)
        .bind(page.since.unwrap_or(0))
        .bind(&page.cursor)
        .bind(&page.before)
        .bind(&page.after)
        .bind(page.limit)
        .bind(page.include_triaged as i64)
        .bind(&page.triage_status)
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

pub async fn recent_activity(
    db: &Db,
    since: Option<i64>,
    limit: i64,
    include_triaged: bool,
    triage_status: Option<&str>,
) -> Result<Vec<Message>> {
    let sql = format!(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages WHERE ingested_at >= ?1{} ORDER BY ingested_at DESC LIMIT ?2",
        triage_clause("messages", 3, 4)
    );
    Ok(sqlx::query_as::<_, Message>(&sql)
        .bind(since.unwrap_or(0))
        .bind(limit)
        .bind(include_triaged as i64)
        .bind(triage_status)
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

/// Soft-exclude or re-include a thread (#54). Hides it from default MCP reads without deleting it.
/// Upserts a registry row if the thread is not present. The bound flag is reused for the update.
pub async fn set_thread_excluded(
    db: &Db,
    channel_id: &str,
    root_ts: &str,
    excluded: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO threads (channel_id, root_ts, excluded)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(channel_id, root_ts) DO UPDATE SET excluded = ?3",
    )
    .bind(channel_id)
    .bind(root_ts)
    .bind(excluded)
    .execute(db)
    .await?;
    Ok(())
}

/// Mute / unmute a thread (#55): future replies stop being ingested. Upserts a registry row.
pub async fn set_thread_muted(db: &Db, channel_id: &str, root_ts: &str, muted: bool) -> Result<()> {
    sqlx::query(
        "INSERT INTO threads (channel_id, root_ts, muted)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(channel_id, root_ts) DO UPDATE SET muted = ?3",
    )
    .bind(channel_id)
    .bind(root_ts)
    .bind(muted)
    .execute(db)
    .await?;
    Ok(())
}

/// Mute / unmute a channel (#55): nothing from it is ingested while muted.
pub async fn set_channel_muted(db: &Db, channel_id: &str, muted: bool) -> Result<()> {
    sqlx::query(
        "INSERT INTO channels (id, muted) VALUES (?1, ?2)
         ON CONFLICT(id) DO UPDATE SET muted = ?2",
    )
    .bind(channel_id)
    .bind(muted)
    .execute(db)
    .await?;
    Ok(())
}

/// Muted channel ids (#55), for the daemon's in-memory ingest filter.
pub async fn load_muted_channels(db: &Db) -> Result<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM channels WHERE muted = 1")
            .fetch_all(db)
            .await?,
    )
}

/// Muted threads as (channel_id, root_ts) (#55), for the in-memory ingest filter.
pub async fn load_muted_threads(db: &Db) -> Result<Vec<(String, String)>> {
    Ok(
        sqlx::query_as("SELECT channel_id, root_ts FROM threads WHERE muted = 1")
            .fetch_all(db)
            .await?,
    )
}

/// Audit a local data-governance action (#53): exclude / mute / purge. Never touches Slack.
pub async fn record_data_action(
    db: &Db,
    action: &str,
    scope: &str,
    channel_id: Option<&str>,
    target: Option<&str>,
    detail: &str,
    ident: &crate::control::Identity,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO data_actions (action, scope, channel_id, target, detail, agent, session_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(action)
    .bind(scope)
    .bind(channel_id)
    .bind(target)
    .bind(detail)
    .bind(&ident.agent)
    .bind(&ident.session_id)
    .execute(db)
    .await?;
    Ok(())
}

// --- Goal registry (#82, Phase 8) ---

/// Insert a goal; returns its new id. created_at/updated_at default to now in the schema.
pub async fn insert_goal(db: &Db, title: &str, description: &str, priority: i64) -> Result<i64> {
    let res = sqlx::query("INSERT INTO goals (title, description, priority) VALUES (?1, ?2, ?3)")
        .bind(title)
        .bind(description)
        .bind(priority)
        .execute(db)
        .await?;
    Ok(res.last_insert_rowid())
}

/// Partial update — each None leaves the existing column untouched (COALESCE). Returns rows affected
/// (0 = no goal with that id). Always bumps updated_at.
pub async fn update_goal(
    db: &Db,
    id: i64,
    title: Option<String>,
    description: Option<String>,
    priority: Option<i64>,
    enabled: Option<bool>,
) -> Result<u64> {
    let res = sqlx::query(
        "UPDATE goals SET
            title       = COALESCE(?2, title),
            description = COALESCE(?3, description),
            priority    = COALESCE(?4, priority),
            enabled     = COALESCE(?5, enabled),
            updated_at  = strftime('%s','now')
         WHERE id = ?1",
    )
    .bind(id)
    .bind(title)
    .bind(description)
    .bind(priority)
    .bind(enabled)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
}

/// All goals, enabled first then by priority (0 = highest), newest id last as a stable tiebreak.
pub async fn list_goals(db: &Db) -> Result<Vec<Goal>> {
    Ok(sqlx::query_as::<_, Goal>(
        "SELECT id, title, description, priority, enabled, created_at, updated_at
         FROM goals ORDER BY enabled DESC, priority ASC, id ASC",
    )
    .fetch_all(db)
    .await?)
}

/// One goal by id, or None.
pub async fn get_goal(db: &Db, id: i64) -> Result<Option<Goal>> {
    Ok(sqlx::query_as::<_, Goal>(
        "SELECT id, title, description, priority, enabled, created_at, updated_at
         FROM goals WHERE id = ?1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// Hard-delete a goal; returns rows affected. Prefer update_goal(enabled=0) for soft-disable.
pub async fn delete_goal(db: &Db, id: i64) -> Result<u64> {
    let res = sqlx::query("DELETE FROM goals WHERE id = ?1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(res.rows_affected())
}

// --- Per-message triage (#83, Phase 8) ---

/// Upsert one message's triage decision (latest wins). `status` must already be validated. Stamps
/// decided_at to now.
pub async fn upsert_triage(
    db: &Db,
    channel_id: &str,
    ts: &str,
    status: &str,
    goal_id: Option<i64>,
    reason: &str,
    decided_by: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO message_triage (channel_id, ts, status, goal_id, reason, decided_by, decided_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, strftime('%s','now'))
         ON CONFLICT(channel_id, ts) DO UPDATE SET
            status     = excluded.status,
            goal_id    = excluded.goal_id,
            reason     = excluded.reason,
            decided_by = excluded.decided_by,
            decided_at = excluded.decided_at",
    )
    .bind(channel_id)
    .bind(ts)
    .bind(status)
    .bind(goal_id)
    .bind(reason)
    .bind(decided_by)
    .execute(db)
    .await?;
    Ok(())
}

/// Delete one message's triage row (decision reversed); returns rows affected.
pub async fn delete_triage(db: &Db, channel_id: &str, ts: &str) -> Result<u64> {
    let res = sqlx::query("DELETE FROM message_triage WHERE channel_id = ?1 AND ts = ?2")
        .bind(channel_id)
        .bind(ts)
        .execute(db)
        .await?;
    Ok(res.rows_affected())
}

/// One message's current triage row, or None if untriaged.
pub async fn get_triage(db: &Db, channel_id: &str, ts: &str) -> Result<Option<MessageTriage>> {
    Ok(sqlx::query_as::<_, MessageTriage>(
        "SELECT channel_id, ts, status, goal_id, reason, decided_by, decided_at
         FROM message_triage WHERE channel_id = ?1 AND ts = ?2",
    )
    .bind(channel_id)
    .bind(ts)
    .fetch_optional(db)
    .await?)
}

// --- Agent decision log (#84, Phase 8) ---

/// Append a judgement to the decision log; returns the new row id. Append-only — never updated.
pub async fn insert_decision(
    db: &Db,
    channel_id: &str,
    ts: &str,
    goal_id: Option<i64>,
    action: &str,
    reason: &str,
    decided_by: &str,
) -> Result<i64> {
    let res = sqlx::query(
        "INSERT INTO agent_decisions (channel_id, ts, goal_id, action, reason, decided_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .bind(channel_id)
    .bind(ts)
    .bind(goal_id)
    .bind(action)
    .bind(reason)
    .bind(decided_by)
    .execute(db)
    .await?;
    Ok(res.last_insert_rowid())
}

/// List decisions newest-first, with optional filters and id-based cursor pagination. `cursor` is
/// the smallest id from the previous page (returns rows with a smaller id). All filters are
/// AND-combined; a None filter matches everything.
#[allow(clippy::too_many_arguments)]
pub async fn list_decisions(
    db: &Db,
    channel_id: Option<&str>,
    ts: Option<&str>,
    goal_id: Option<i64>,
    action: Option<&str>,
    since: Option<i64>,
    cursor: Option<i64>,
    limit: i64,
) -> Result<Vec<AgentDecision>> {
    Ok(sqlx::query_as::<_, AgentDecision>(
        "SELECT id, channel_id, ts, goal_id, action, reason, decided_by, created_at
         FROM agent_decisions
         WHERE (?1 IS NULL OR channel_id = ?1)
           AND (?2 IS NULL OR ts = ?2)
           AND (?3 IS NULL OR goal_id = ?3)
           AND (?4 IS NULL OR action = ?4)
           AND (?5 IS NULL OR created_at >= ?5)
           AND (?6 IS NULL OR id < ?6)
         ORDER BY id DESC
         LIMIT ?7",
    )
    .bind(channel_id)
    .bind(ts)
    .bind(goal_id)
    .bind(action)
    .bind(since)
    .bind(cursor)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// The ranked triage queue (#87): one call returning everything needing attention since the
/// cursor, strongest signal first. Four sources UNIONed with a rank column — 1 unacknowledged
/// alerts, 2 mentions of `me`, 3 new replies in subscribed (or, when `me` is set, participated)
/// threads past `last_seen_ts`, 4 root messages — then deduped per message keeping the best rank.
/// Global excludes compose the #85 visibility rules: muted channels, muted/excluded threads, and
/// messages triaged irrelevant/handled. `since` is an `ingested_at` lower bound (NOT message ts):
/// a late-scraped old message still enters the queue. Mention/participant tiers are skipped when
/// `me` is None — identity comes from the caller, the DB stores none.
/// The `FROM ... GROUP BY` body shared by `triage_queue` and `pending_count` (#87/#92): the four
/// UNIONed signal sources, the global #85 visibility excludes, and the per-message dedup grouping.
/// Binds: ?1 = `me` (nullable), ?2 = `since` (ingested_at lower bound), ?3 = `channel_id` (nullable).
/// Kept as one const so the cheap wake-up count can never drift from the ranked queue it counts.
const TRIAGE_QUEUE_BODY: &str = "
         FROM (
            SELECT m.id, m.channel_id, m.ts, m.user, m.text, m.thread_ts, m.permalink,
                   m.ingested_at, 1 AS rank
              FROM alerts a
              JOIN messages m ON m.channel_id = a.channel_id AND m.ts = a.ts
             WHERE a.acknowledged = 0
            UNION ALL
            SELECT m.id, m.channel_id, m.ts, m.user, m.text, m.thread_ts, m.permalink,
                   m.ingested_at, 2
              FROM messages m
             WHERE ?1 IS NOT NULL AND m.text LIKE '%' || ?1 || '%'
            UNION ALL
            SELECT m.id, m.channel_id, m.ts, m.user, m.text, m.thread_ts, m.permalink,
                   m.ingested_at, 3
              FROM messages m
              JOIN threads t ON t.channel_id = m.channel_id AND t.root_ts = m.thread_ts
             WHERE m.ts != t.root_ts
               AND m.ts > t.last_seen_ts
               AND (t.subscribed = 1
                    OR (?1 IS NOT NULL AND t.participants LIKE '%' || ?1 || '%'))
            UNION ALL
            SELECT m.id, m.channel_id, m.ts, m.user, m.text, m.thread_ts, m.permalink,
                   m.ingested_at, 4
              FROM messages m
             WHERE m.thread_ts IS NULL OR m.thread_ts = m.ts
         ) q
         WHERE q.ingested_at >= ?2
           AND (?3 IS NULL OR q.channel_id = ?3)
           AND NOT EXISTS (SELECT 1 FROM channels c
                            WHERE c.id = q.channel_id AND c.muted = 1)
           AND NOT EXISTS (SELECT 1 FROM threads tx
                            WHERE tx.channel_id = q.channel_id
                              AND tx.root_ts = COALESCE(q.thread_ts, q.ts)
                              AND (tx.muted = 1 OR tx.excluded = 1))
           AND NOT EXISTS (SELECT 1 FROM message_triage mt
                            WHERE mt.channel_id = q.channel_id AND mt.ts = q.ts
                              AND mt.status IN ('irrelevant','handled'))
         GROUP BY q.channel_id, q.ts";

pub async fn triage_queue(
    db: &Db,
    me: Option<&str>,
    since: i64,
    channel_id: Option<&str>,
    limit: i64,
) -> Result<Vec<crate::models::QueueItem>> {
    let me = me.map(|m| m.trim_start_matches('@').to_string());
    let sql = format!(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at,
                MIN(rank) AS rank{TRIAGE_QUEUE_BODY}
         ORDER BY MIN(rank) ASC, q.ts DESC
         LIMIT ?4"
    );
    Ok(sqlx::query_as::<_, crate::models::QueueItem>(&sql)
        .bind(me)
        .bind(since)
        .bind(channel_id)
        .bind(limit)
        .fetch_all(db)
        .await?)
}

/// Cheap wake-up check for scheduled autonomous runs (#92): how much is pending since the agent's
/// cursor, in one round-trip, so an empty workspace costs a single query and exits. `queue` is the
/// exact size of the ranked `triage_queue` (same filters via `TRIAGE_QUEUE_BODY`); `alerts` counts
/// the rank-1 unacknowledged alerts and `mentions` the rank-2 mentions of `me`, both as their own
/// signal so the caller can decide without pulling the worklist.
pub async fn pending_count(
    db: &Db,
    me: Option<&str>,
    since: i64,
) -> Result<crate::models::PendingCount> {
    let me = me.map(|m| m.trim_start_matches('@').to_string());
    let queue: i64 = sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM (SELECT 1{TRIAGE_QUEUE_BODY})"
    ))
    .bind(&me)
    .bind(since)
    .bind(Option::<String>::None)
    .fetch_one(db)
    .await?;
    // Unacknowledged alerts whose message is still visible (not triaged away / muted), since cursor.
    let alerts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alerts a
          JOIN messages m ON m.channel_id = a.channel_id AND m.ts = a.ts
         WHERE a.acknowledged = 0 AND m.ingested_at >= ?1
           AND NOT EXISTS (SELECT 1 FROM message_triage mt
                            WHERE mt.channel_id = m.channel_id AND mt.ts = m.ts
                              AND mt.status IN ('irrelevant','handled'))",
    )
    .bind(since)
    .fetch_one(db)
    .await?;
    // Mentions of me since cursor, excluding triaged-away messages. Zero when me is None.
    let mentions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages m
         WHERE ?1 IS NOT NULL AND m.text LIKE '%' || ?1 || '%' AND m.ingested_at >= ?2
           AND NOT EXISTS (SELECT 1 FROM message_triage mt
                            WHERE mt.channel_id = m.channel_id AND mt.ts = m.ts
                              AND mt.status IN ('irrelevant','handled'))",
    )
    .bind(&me)
    .bind(since)
    .fetch_one(db)
    .await?;
    Ok(crate::models::PendingCount {
        queue,
        alerts,
        mentions,
        since_cursor_ts: since,
    })
}

/// Per-agent triage cursor (#87): the `ingested_at` watermark up to which an agent has drained
/// the queue. Stored as a `settings` row `triage_cursor:<agent>`; 0 when never set. Advanced
/// explicitly by the agent (never auto) so a crashed run cannot skip messages.
pub async fn get_triage_cursor(db: &Db, agent: &str) -> Result<i64> {
    let v: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'triage_cursor:' || ?1")
            .bind(agent)
            .fetch_optional(db)
            .await?;
    Ok(v.and_then(|s| s.parse().ok()).unwrap_or(0))
}

pub async fn set_triage_cursor(db: &Db, agent: &str, ingested_at: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES ('triage_cursor:' || ?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(agent)
    .bind(ingested_at.to_string())
    .execute(db)
    .await?;
    Ok(())
}

// --- Hard purge (#56) ---
// Per-scope WHERE clauses over (?1 = channel_id, ?2 = id). `id` is unused for channel scope.
// Returned as (messages, reactions, threads?, files); threads is None for message scope.
fn scope_sql(
    scope: &str,
) -> Result<(
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static str,
)> {
    Ok(match scope {
        "channel" => (
            "channel_id = ?1",
            "channel_id = ?1",
            Some("channel_id = ?1"),
            "channel_id = ?1",
        ),
        "thread" => (
            "channel_id = ?1 AND (ts = ?2 OR thread_ts = ?2)",
            "channel_id = ?1 AND ts IN (SELECT ts FROM messages WHERE channel_id = ?1 AND (ts = ?2 OR thread_ts = ?2))",
            Some("channel_id = ?1 AND root_ts = ?2"),
            "channel_id = ?1 AND ts IN (SELECT ts FROM messages WHERE channel_id = ?1 AND (ts = ?2 OR thread_ts = ?2))",
        ),
        "message" => (
            "channel_id = ?1 AND ts = ?2",
            "channel_id = ?1 AND ts = ?2",
            None,
            "channel_id = ?1 AND ts = ?2",
        ),
        _ => return Err(anyhow::anyhow!("scope must be channel | thread | message")),
    })
}

async fn count_scoped(db: &Db, sql: &str, scope: &str, channel: &str, id: &str) -> Result<i64> {
    let q = sqlx::query_scalar::<_, i64>(sql).bind(channel);
    let q = if scope == "channel" { q } else { q.bind(id) };
    Ok(q.fetch_one(db).await?)
}

async fn exec_scoped(db: &Db, sql: &str, scope: &str, channel: &str, id: &str) -> Result<i64> {
    let q = sqlx::query(sql).bind(channel);
    let q = if scope == "channel" { q } else { q.bind(id) };
    Ok(q.execute(db).await?.rows_affected() as i64)
}

/// Files whose blobs a purge of this scope would touch (#56) — for unlinking + byte counting.
pub async fn files_in_scope(
    db: &Db,
    scope: &str,
    channel: &str,
    id: &str,
) -> Result<Vec<crate::models::FileRow>> {
    let (_, _, _, f) = scope_sql(scope)?;
    let sql = format!(
        "SELECT channel_id, ts, name, url, mimetype, thumb_url, is_snippet, ingested_at, local_path
         FROM files WHERE {f}"
    );
    let q = sqlx::query_as::<_, crate::models::FileRow>(&sql).bind(channel);
    let q = if scope == "channel" { q } else { q.bind(id) };
    Ok(q.fetch_all(db).await?)
}

/// What a purge of this scope would remove (#56), counted without deleting.
pub async fn purge_counts(
    db: &Db,
    scope: &str,
    channel: &str,
    id: &str,
) -> Result<crate::models::PurgeCounts> {
    let (m, r, t, f) = scope_sql(scope)?;
    Ok(crate::models::PurgeCounts {
        messages: count_scoped(
            db,
            &format!("SELECT COUNT(*) FROM messages WHERE {m}"),
            scope,
            channel,
            id,
        )
        .await?,
        reactions: count_scoped(
            db,
            &format!("SELECT COUNT(*) FROM reactions WHERE {r}"),
            scope,
            channel,
            id,
        )
        .await?,
        threads: match t {
            Some(tw) => {
                count_scoped(
                    db,
                    &format!("SELECT COUNT(*) FROM threads WHERE {tw}"),
                    scope,
                    channel,
                    id,
                )
                .await?
            }
            None => 0,
        },
        files: count_scoped(
            db,
            &format!("SELECT COUNT(*) FROM files WHERE {f}"),
            scope,
            channel,
            id,
        )
        .await?,
    })
}

/// Hard-delete a scope's rows (#56). Deletes reactions/files/threads before messages so the
/// subqueries that reference `messages` still resolve. Returns the rows removed.
pub async fn purge_rows(
    db: &Db,
    scope: &str,
    channel: &str,
    id: &str,
) -> Result<crate::models::PurgeCounts> {
    let (m, r, t, f) = scope_sql(scope)?;
    let reactions = exec_scoped(
        db,
        &format!("DELETE FROM reactions WHERE {r}"),
        scope,
        channel,
        id,
    )
    .await?;
    let files = exec_scoped(
        db,
        &format!("DELETE FROM files WHERE {f}"),
        scope,
        channel,
        id,
    )
    .await?;
    let threads = match t {
        Some(tw) => {
            exec_scoped(
                db,
                &format!("DELETE FROM threads WHERE {tw}"),
                scope,
                channel,
                id,
            )
            .await?
        }
        None => 0,
    };
    let messages = exec_scoped(
        db,
        &format!("DELETE FROM messages WHERE {m}"),
        scope,
        channel,
        id,
    )
    .await?;
    Ok(crate::models::PurgeCounts {
        messages,
        reactions,
        threads,
        files,
    })
}

/// Null the local_path of downloaded files in a scope (#56, purge_files) — frees disk while keeping
/// metadata + Slack URL so they can be re-downloaded. Returns rows updated.
pub async fn clear_local_paths_in_scope(
    db: &Db,
    scope: &str,
    channel: &str,
    id: &str,
) -> Result<i64> {
    let (_, _, _, f) = scope_sql(scope)?;
    exec_scoped(
        db,
        &format!("UPDATE files SET local_path = '' WHERE local_path <> '' AND {f}"),
        scope,
        channel,
        id,
    )
    .await
}

/// Retention policy (#59), or the default (off) if unset.
pub async fn get_retention_config(db: &Db) -> Result<crate::models::RetentionConfig> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'retention_config'")
            .fetch_optional(db)
            .await?;
    Ok(raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

/// Background re-scrape policy for watched threads, or the default (off) if unset.
pub async fn get_rescrape_config(db: &Db) -> Result<crate::models::RescrapeConfig> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'rescrape_config'")
            .fetch_optional(db)
            .await?;
    Ok(raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

/// Persist the background re-scrape policy.
pub async fn set_rescrape_config(db: &Db, cfg: &crate::models::RescrapeConfig) -> Result<()> {
    let value = serde_json::to_string(cfg)?;
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES ('rescrape_config', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(value)
    .execute(db)
    .await?;
    Ok(())
}

/// Persist the retention policy (#59).
pub async fn set_retention_config(db: &Db, cfg: &crate::models::RetentionConfig) -> Result<()> {
    let value = serde_json::to_string(cfg)?;
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES ('retention_config', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(value)
    .execute(db)
    .await?;
    Ok(())
}

/// Age-based purge (#59): delete messages (and their reactions + files) ingested before `cutoff`
/// (epoch seconds). Returns the rows removed. Threads registry rows are left (small, harmless).
pub async fn purge_messages_older_than(db: &Db, cutoff: i64) -> Result<crate::models::PurgeCounts> {
    // Delete reactions of soon-to-be-deleted messages first (no ingested_at of their own).
    let reactions = sqlx::query(
        "DELETE FROM reactions WHERE (channel_id, ts) IN
            (SELECT channel_id, ts FROM messages WHERE ingested_at < ?1)",
    )
    .bind(cutoff)
    .execute(db)
    .await?
    .rows_affected() as i64;
    let files = sqlx::query("DELETE FROM files WHERE ingested_at < ?1")
        .bind(cutoff)
        .execute(db)
        .await?
        .rows_affected() as i64;
    let messages = sqlx::query("DELETE FROM messages WHERE ingested_at < ?1")
        .bind(cutoff)
        .execute(db)
        .await?
        .rows_affected() as i64;
    Ok(crate::models::PurgeCounts {
        messages,
        reactions,
        threads: 0,
        files,
    })
}

/// Downloaded files (local_path set), oldest first (#59) — the LRU eviction order for the file cap.
pub async fn downloaded_files_oldest_first(db: &Db) -> Result<Vec<crate::models::FileRow>> {
    Ok(sqlx::query_as::<_, crate::models::FileRow>(
        "SELECT channel_id, ts, name, url, mimetype, thumb_url, is_snippet, ingested_at, local_path
         FROM files WHERE local_path <> '' ORDER BY ingested_at ASC",
    )
    .fetch_all(db)
    .await?)
}

/// Store metrics (#69): counts across the main tables. Bytes are added by the daemon (it stats the
/// DB file). Returns (messages, channels, threads, watched, files, files_downloaded, alerts).
pub async fn stats(db: &Db) -> Result<(i64, i64, i64, i64, i64, i64, i64, i64)> {
    let count = |sql: &'static str| async move {
        sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(db)
            .await
            .unwrap_or(0)
    };
    // Most recent message ingest time (epoch seconds), 0 if no messages yet — drives the popup's
    // last-ingest recency indicator (#73). MAX over an empty table is NULL, hence the Option.
    let last_ingest = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(ingested_at) FROM messages")
        .fetch_one(db)
        .await
        .ok()
        .flatten()
        .unwrap_or(0);
    Ok((
        count("SELECT COUNT(*) FROM messages").await,
        count("SELECT COUNT(*) FROM channels").await,
        count("SELECT COUNT(*) FROM threads").await,
        count("SELECT COUNT(*) FROM threads WHERE subscribed = 1 AND muted = 0").await,
        count("SELECT COUNT(*) FROM files").await,
        count("SELECT COUNT(*) FROM files WHERE local_path <> ''").await,
        count("SELECT COUNT(*) FROM alerts").await,
        last_ingest,
    ))
}

/// Per-channel storage breakdown for the Data management tab (#115): message / thread / distinct-user
/// / file counts plus an approximate stored-byte size, so the user can see what a purge would delete.
/// Bytes are approximated from message `text` + `raw_json` lengths (SQLite has no per-row size and
/// file blobs live on disk, not in the DB); it is a lower bound, labelled approximate in the UI.
/// Ordered by message count desc so the heaviest channels surface first. Returns
/// `(channel_id, name, messages, threads, users, files, bytes)` per channel.
pub async fn channel_storage_stats(
    db: &Db,
) -> Result<Vec<(String, String, i64, i64, i64, i64, i64)>> {
    let rows = sqlx::query_as::<_, (String, String, i64, i64, i64, i64, i64)>(
        "SELECT c.id, c.name, \
           (SELECT COUNT(*) FROM messages m WHERE m.channel_id = c.id) AS messages, \
           (SELECT COUNT(*) FROM threads t WHERE t.channel_id = c.id) AS threads, \
           (SELECT COUNT(DISTINCT m.user) FROM messages m WHERE m.channel_id = c.id AND m.user <> '') AS users, \
           (SELECT COUNT(*) FROM files f WHERE f.channel_id = c.id) AS files, \
           (SELECT COALESCE(SUM(LENGTH(m.text) + LENGTH(COALESCE(m.raw_json, ''))), 0) \
              FROM messages m WHERE m.channel_id = c.id) AS bytes \
         FROM channels c \
         ORDER BY messages DESC, c.id",
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// A thread's governance flags (muted, excluded, subscribed) (#65), or all-false if unregistered.
pub async fn thread_flags(db: &Db, channel_id: &str, root_ts: &str) -> Result<(bool, bool, bool)> {
    let row: Option<(bool, bool, bool)> = sqlx::query_as(
        "SELECT muted, excluded, subscribed FROM threads WHERE channel_id = ?1 AND root_ts = ?2",
    )
    .bind(channel_id)
    .bind(root_ts)
    .fetch_optional(db)
    .await?;
    Ok(row.unwrap_or((false, false, false)))
}

/// Which of the given message `ts` (in `channel_id`) are in the DB (#58 indicator).
pub async fn stored_ts(db: &Db, channel_id: &str, ts: &[String]) -> Result<Vec<String>> {
    if ts.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = (0..ts.len())
        .map(|i| format!("?{}", i + 2))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("SELECT ts FROM messages WHERE channel_id = ?1 AND ts IN ({placeholders})");
    let mut q = sqlx::query_scalar::<_, String>(&sql).bind(channel_id);
    for t in ts {
        q = q.bind(t);
    }
    Ok(q.fetch_all(db).await?)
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
         WHERE subscribed = 1 AND muted = 0
         ORDER BY last_ts DESC",
    )
    .fetch_all(db)
    .await?)
}

/// Emoji names that signal a thread was resolved (#33). Heuristic — Slack has no native resolved
/// flag, so a check-mark reaction on the root is the convention we recognize.
const RESOLVED_EMOJI: &str = "'white_check_mark','heavy_check_mark','ballot_box_with_check'";

/// Thread state for a channel (#33), registry-backed. Adds derived state on top of the rollup:
/// `resolved` (heuristic — check-mark reaction on the root), `new_reply_count` (replies newer than
/// `last_seen_ts`), and the seen marker itself. Most-recently-active first.
pub async fn thread_states(
    db: &Db,
    channel_id: &str,
    limit: i64,
    include_excluded: bool,
    include_triaged: bool,
    triage_status: Option<&str>,
) -> Result<Vec<crate::models::ThreadState>> {
    // Soft-excluded threads (#54) are hidden by default; muted threads (#55, incl. forget
    // tombstones) are not being collected, so they are hidden from the thread list too.
    let excluded_filter = if include_excluded {
        "AND t.muted = 0"
    } else {
        "AND t.excluded = 0 AND t.muted = 0"
    };
    // Triage filter on the thread ROOT (#85): a root triaged irrelevant/handled drops the thread
    // from the default list; triage_status returns only threads whose root has that status.
    let triage = triage_clause_on("t.channel_id", "t.root_ts", 3, 4);
    let sql = format!(
        "SELECT t.root_ts, t.reply_count, t.last_ts, t.participants, t.root_text, t.subscribed,
                EXISTS(SELECT 1 FROM reactions x
                        WHERE x.channel_id = t.channel_id AND x.ts = t.root_ts
                          AND x.emoji IN ({RESOLVED_EMOJI})) AS resolved,
                (SELECT COUNT(*) FROM messages m
                  WHERE m.channel_id = t.channel_id AND m.thread_ts = t.root_ts
                    AND m.ts > t.last_seen_ts) AS new_reply_count,
                t.last_seen_ts, t.excluded
         FROM threads t
         WHERE t.channel_id = ?1 {excluded_filter}{triage}
         ORDER BY t.last_ts DESC LIMIT ?2"
    );
    Ok(sqlx::query_as::<_, crate::models::ThreadState>(&sql)
        .bind(channel_id)
        .bind(limit)
        .bind(include_triaged as i64)
        .bind(triage_status)
        .fetch_all(db)
        .await?)
}

/// State for a single thread (#33), or None if it is not in the registry.
pub async fn thread_state(
    db: &Db,
    channel_id: &str,
    root_ts: &str,
) -> Result<Option<crate::models::ThreadState>> {
    let sql = format!(
        "SELECT t.root_ts, t.reply_count, t.last_ts, t.participants, t.root_text, t.subscribed,
                EXISTS(SELECT 1 FROM reactions x
                        WHERE x.channel_id = t.channel_id AND x.ts = t.root_ts
                          AND x.emoji IN ({RESOLVED_EMOJI})) AS resolved,
                (SELECT COUNT(*) FROM messages m
                  WHERE m.channel_id = t.channel_id AND m.thread_ts = t.root_ts
                    AND m.ts > t.last_seen_ts) AS new_reply_count,
                t.last_seen_ts, t.excluded
         FROM threads t
         WHERE t.channel_id = ?1 AND t.root_ts = ?2 LIMIT 1"
    );
    Ok(sqlx::query_as::<_, crate::models::ThreadState>(&sql)
        .bind(channel_id)
        .bind(root_ts)
        .fetch_optional(db)
        .await?)
}

/// Mark a thread seen up to its newest message (#33): sets `last_seen_ts` so `new_reply_count` goes
/// to zero until newer replies arrive. Upserts a registry row if the thread is not yet present.
/// Returns the ts marked. (Daemon-only — the MCP server routes here via the control socket.)
pub async fn mark_thread_seen(db: &Db, channel_id: &str, root_ts: &str) -> Result<String> {
    let last: String = sqlx::query_scalar(
        "SELECT COALESCE(MAX(ts), '') FROM messages
          WHERE channel_id = ?1 AND (ts = ?2 OR thread_ts = ?2)",
    )
    .bind(channel_id)
    .bind(root_ts)
    .fetch_one(db)
    .await?;
    sqlx::query(
        "INSERT INTO threads (channel_id, root_ts, last_seen_ts)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(channel_id, root_ts) DO UPDATE SET last_seen_ts = excluded.last_seen_ts",
    )
    .bind(channel_id)
    .bind(root_ts)
    .bind(&last)
    .execute(db)
    .await?;
    Ok(last)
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
    let sql = format!(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE user = ?1
           AND ingested_at >= ?2
           AND (?3 IS NULL OR ts < ?3)
           AND (?4 IS NULL OR ts < ?4)
           AND (?5 IS NULL OR ts > ?5){}
         ORDER BY ts DESC LIMIT ?6",
        triage_clause("messages", 7, 8)
    );
    Ok(sqlx::query_as::<_, Message>(&sql)
        .bind(user)
        .bind(page.since.unwrap_or(0))
        .bind(&page.cursor)
        .bind(&page.before)
        .bind(&page.after)
        .bind(page.limit)
        .bind(page.include_triaged as i64)
        .bind(&page.triage_status)
        .fetch_all(db)
        .await?)
}

/// Messages mentioning `needle` (#16). Matches `@needle` or bare `needle` substrings.
pub async fn mentions(db: &Db, needle: &str, page: &Page) -> Result<Vec<Message>> {
    let like = format!("%{}%", needle.trim_start_matches('@'));
    let sql = format!(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE text LIKE ?1
           AND ingested_at >= ?2
           AND (?3 IS NULL OR ts < ?3){}
         ORDER BY ts DESC LIMIT ?4",
        triage_clause("messages", 5, 6)
    );
    Ok(sqlx::query_as::<_, Message>(&sql)
        .bind(like)
        .bind(page.since.unwrap_or(0))
        .bind(&page.cursor)
        .bind(page.limit)
        .bind(page.include_triaged as i64)
        .bind(&page.triage_status)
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

/// Count write attempts that consumed rate budget in the trailing `window_secs`. Explicit status
/// allowlist (#89): parked queue states (queued/rejected/expired/canceled) must not eat the rate
/// limit — only attempts that reached (or simulated reaching) Slack count.
pub async fn count_recent_writes(db: &Db, window_secs: i64) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbound_actions
         WHERE status IN ('proposed','dry_run','sent')
           AND created_at >= strftime('%s','now') - ?1",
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
    ident: &crate::control::Identity,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO outbound_actions (action, channel, text, status, reason, agent, session_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(action)
    .bind(channel)
    .bind(text)
    .bind(status)
    .bind(reason)
    .bind(&ident.agent)
    .bind(&ident.session_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Recent audit-log entries, newest first.
pub async fn list_outbound(
    db: &Db,
    agent: Option<&str>,
    status: Option<&str>,
    limit: i64,
) -> Result<Vec<OutboundAction>> {
    Ok(sqlx::query_as::<_, OutboundAction>(
        "SELECT id, action, channel, text, status, reason, agent, session_id, args_json, created_at
         FROM outbound_actions
         WHERE (?1 IS NULL OR agent = ?1)
           AND (?2 IS NULL OR status = ?2)
         ORDER BY created_at DESC, id DESC LIMIT ?3",
    )
    .bind(agent)
    .bind(status)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

// ---- approval queue (#89) ----

/// Park a gated write as `queued` (#89), keeping the full args so approval can execute the exact
/// proposed action later. Returns the queue row id the agent polls/cancels by.
pub async fn record_queued(
    db: &Db,
    action: &str,
    channel: Option<&str>,
    text: Option<&str>,
    args_json: &str,
    ident: &crate::control::Identity,
) -> Result<i64> {
    let res = sqlx::query(
        "INSERT INTO outbound_actions (action, channel, text, status, reason, agent, session_id, args_json)
         VALUES (?1, ?2, ?3, 'queued', 'awaiting human approval', ?4, ?5, ?6)",
    )
    .bind(action)
    .bind(channel)
    .bind(text)
    .bind(&ident.agent)
    .bind(&ident.session_id)
    .bind(args_json)
    .execute(db)
    .await?;
    Ok(res.last_insert_rowid())
}

/// One audit row by id (#89) — approval/cancel loads the queued row before acting on it.
pub async fn get_outbound(db: &Db, id: i64) -> Result<Option<OutboundAction>> {
    Ok(sqlx::query_as::<_, OutboundAction>(
        "SELECT id, action, channel, text, status, reason, agent, session_id, args_json, created_at
         FROM outbound_actions WHERE id = ?1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// All writes awaiting approval, oldest first (the order a human should review them in).
pub async fn list_queued(db: &Db) -> Result<Vec<OutboundAction>> {
    Ok(sqlx::query_as::<_, OutboundAction>(
        "SELECT id, action, channel, text, status, reason, agent, session_id, args_json, created_at
         FROM outbound_actions WHERE status = 'queued'
         ORDER BY created_at ASC, id ASC",
    )
    .fetch_all(db)
    .await?)
}

/// Transition a queued row to a terminal status (#89). Guarded on `status = 'queued'` so two
/// concurrent resolutions (or a resolve racing the TTL sweep) cannot double-fire — exactly one
/// caller sees rows_affected = 1. Also clears args_json: once resolved the payload is dead weight
/// and there is no reason to keep a ready-to-send action lying around.
pub async fn resolve_queued_status(db: &Db, id: i64, status: &str, reason: &str) -> Result<bool> {
    let res = sqlx::query(
        "UPDATE outbound_actions SET status = ?2, reason = ?3, args_json = ''
         WHERE id = ?1 AND status = 'queued'",
    )
    .bind(id)
    .bind(status)
    .bind(reason)
    .execute(db)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Unguarded status/reason update (#89) — only for finishing an approval the caller already
/// claimed via `resolve_queued_status` (e.g. flipping the optimistic `sent` to `failed` when the
/// relay errored). Everything else must go through the guarded transition.
pub async fn set_outbound_status(db: &Db, id: i64, status: &str, reason: &str) -> Result<()> {
    sqlx::query("UPDATE outbound_actions SET status = ?2, reason = ?3 WHERE id = ?1")
        .bind(id)
        .bind(status)
        .bind(reason)
        .execute(db)
        .await?;
    Ok(())
}

/// Expire queued writes older than the TTL (#89). Returns how many expired.
pub async fn expire_queued(db: &Db, ttl_secs: i64) -> Result<u64> {
    let res = sqlx::query(
        "UPDATE outbound_actions
         SET status = 'expired', reason = 'queued write expired before approval', args_json = ''
         WHERE status = 'queued' AND created_at < strftime('%s','now') - ?1",
    )
    .bind(ttl_secs)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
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
