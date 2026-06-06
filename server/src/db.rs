//! SQLite access layer (sqlx, WAL mode). Daemon writes; MCP reads. Same file, concurrent.

use anyhow::Result;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Pool, Sqlite};
use std::str::FromStr;

use crate::models::{Alert, AlertRule, Channel, Message};

pub type Db = Pool<Sqlite>;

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
    for stmt in include_str!("../migrations/0001_init.sql").split(';') {
        let s = stmt.trim();
        if !s.is_empty() {
            sqlx::query(s).execute(&pool).await?;
        }
    }
    Ok(pool)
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

pub async fn channel_history(
    db: &Db,
    channel_id: &str,
    limit: i64,
    since: Option<i64>,
) -> Result<Vec<Message>> {
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE channel_id = ?1 AND ingested_at >= ?2
         ORDER BY ts DESC LIMIT ?3",
    )
    .bind(channel_id)
    .bind(since.unwrap_or(0))
    .bind(limit)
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
    since: Option<i64>,
    limit: i64,
) -> Result<Vec<Message>> {
    let like = format!("%{}%", query);
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages
         WHERE text LIKE ?1
           AND (?2 IS NULL OR channel_id = ?2)
           AND ingested_at >= ?3
         ORDER BY ts DESC LIMIT ?4",
    )
    .bind(like)
    .bind(channel_id)
    .bind(since.unwrap_or(0))
    .bind(limit)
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

pub async fn recent_activity(db: &Db, since: Option<i64>) -> Result<Vec<Message>> {
    Ok(sqlx::query_as::<_, Message>(
        "SELECT id, channel_id, ts, user, text, thread_ts, permalink, ingested_at
         FROM messages WHERE ingested_at >= ?1 ORDER BY ingested_at DESC LIMIT 100",
    )
    .bind(since.unwrap_or(0))
    .fetch_all(db)
    .await?)
}
