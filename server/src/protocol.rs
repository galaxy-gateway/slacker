//! WebSocket wire contract with the Chrome extension. Mirror of
//! extension/src/shared/protocol.js and docs/ws-protocol.md.
//!
//! Inbound frames are `{ "type": "...", "data": {...} }`. We deserialize into `Inbound`
//! using serde's internally-tagged enum on the `type` field.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Inbound {
    Hello(Hello),
    Message(IngestMessage),
    Thread(IngestThread),
    Reaction(IngestReaction),
    SetRules(SetRules),
    Ping,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Hello {
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IngestMessage {
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    pub ts: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub thread_ts: Option<String>,
    #[serde(default)]
    pub permalink: Option<String>,
    #[serde(default)]
    pub reactions: Vec<IngestReactionInline>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IngestReactionInline {
    pub emoji: String,
    #[serde(default = "one")]
    pub count: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IngestThread {
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    pub thread_ts: String,
    #[serde(default)]
    pub replies: Vec<ThreadReply>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThreadReply {
    pub ts: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reactions: Vec<IngestReactionInline>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IngestReaction {
    pub channel_id: String,
    pub ts: String,
    pub emoji: String,
    #[serde(default)]
    pub user: String,
    #[serde(default = "one")]
    pub count: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetRules {
    #[serde(default)]
    pub rules: Vec<crate::models::AlertRule>,
}

fn one() -> i64 {
    1
}

/// Outbound frames daemon -> extension.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Outbound {
    Ack,
    Pong,
    Alert(AlertPush),
}

#[derive(Debug, Clone, Serialize)]
pub struct AlertPush {
    pub rule_id: Option<i64>,
    pub title: String,
    pub summary: String,
    pub channel_id: String,
    pub ts: String,
}
