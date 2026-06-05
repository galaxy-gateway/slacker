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
