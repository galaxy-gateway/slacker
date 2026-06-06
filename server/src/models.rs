//! Data models. DB rows derive `FromRow`; wire structs derive Serialize/Deserialize.

use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub workspace: String,
    pub last_seen: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Message {
    pub id: i64,
    pub channel_id: String,
    pub ts: String,
    pub user: String,
    pub text: String,
    pub thread_ts: Option<String>,
    pub permalink: Option<String>,
    pub ingested_at: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Reaction {
    pub channel_id: String,
    pub ts: String,
    pub emoji: String,
    pub user: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AlertRule {
    #[serde(default)]
    pub id: i64,
    pub kind: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub channel_filter: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: i64,
}

fn default_enabled() -> i64 {
    1
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Alert {
    pub id: i64,
    pub rule_id: Option<i64>,
    pub channel_id: String,
    pub ts: String,
    pub summary: String,
    pub matched_at: i64,
    pub acknowledged: i64,
}

/// One thread in a channel (#13): root ts, reply count, last activity, participants.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ThreadInfo {
    pub root_ts: String,
    pub reply_count: i64,
    pub last_ts: String,
    pub participants: Option<String>, // GROUP_CONCAT of distinct repliers
    pub root_text: Option<String>,
}

/// A user + their message count, used in channel summaries (#14).
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct UserCount {
    pub user: String,
    pub count: i64,
}

/// Structured channel summary (#14) — the agent writes the prose.
#[derive(Debug, Clone, Serialize)]
pub struct ChannelSummary {
    pub channel_id: String,
    pub message_count: i64,
    pub participant_count: i64,
    pub thread_count: i64,
    pub first_ts: Option<String>,
    pub last_ts: Option<String>,
    pub top_participants: Vec<UserCount>,
}

/// A message ranked by total reaction count (#16).
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ReactedMessage {
    pub channel_id: String,
    pub ts: String,
    pub user: String,
    pub text: String,
    pub total_reactions: i64,
}
