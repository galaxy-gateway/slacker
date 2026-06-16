//! WebSocket wire contract with the Chrome extension. Mirror of
//! extension/src/shared/protocol.js and docs/ws-protocol.md.
//!
//! Inbound frames are `{ "type": "...", "data": {...} }`. We deserialize into `Inbound`
//! using serde's internally-tagged enum on the `type` field.

use serde::{Deserialize, Serialize};

/// Wire-contract version. Bump when a frame's shape changes incompatibly. The extension sends its
/// version in `hello`; the daemon replies with its own in `ack` and warns on mismatch (#46).
/// v2 (#9): adds the `command` / `command_result` relay frames.
/// v3 (#57): adds the `data_action` governance frame.
/// v4 (#58): adds `query_stored` / `stored_result` for the backed-up indicator.
/// v5 (#65): adds `query_thread_state` / `thread_state`.
/// v6 (#69): adds `query_stats` / `stats`.
/// v7 (#89): adds `query_queued` / `resolve_queued` / `queued_list` for the approval queue.
/// v8 (#93): `hello` gains a required `token` field; the daemon closes unauthenticated connections.
/// v9 (#115): adds `query_data_stats` / `data_stats` for the per-channel storage breakdown.
pub const PROTOCOL_VERSION: u32 = 9;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Inbound {
    Hello(Hello),
    Message(IngestMessage),
    Thread(IngestThread),
    Reaction(IngestReaction),
    SetRules(SetRules),
    Ping,
    /// Reply to a daemon-issued `command` (#9).
    CommandResult(CommandResult),
    /// Update the write-as-user policy from the popup (#22).
    SetWriteConfig(crate::models::WriteConfig),
    /// Local data-governance action from the popup (#57): mute / exclude / forget. The same
    /// operations MCP reaches via the control socket, but driven from the extension UI.
    DataAction(DataActionFrame),
    /// Ask which of these message ts are stored (#58 indicator). Daemon replies `stored_result`.
    QueryStored(QueryStored),
    /// Ask a thread's governance state (#65). Daemon replies `thread_state`.
    QueryThreadState(QueryThreadState),
    /// Ask for store metrics (#69). Daemon replies `stats`.
    QueryStats,
    /// Ask for the per-channel storage breakdown (#115). Daemon replies `data_stats`.
    QueryDataStats,
    /// Ask for the approval queue (#89). Daemon replies `queued_list`.
    QueryQueued,
    /// Resolve one queued write from the popup (#89): approve (re-gate + relay) or reject.
    /// HUMAN-ONLY by construction — this frame exists on the extension WS, not the control
    /// socket, so no MCP agent can approve its own writes. Daemon replies `queued_list`.
    ResolveQueued(ResolveQueued),
}

/// Approve or reject one queued write (#89).
#[derive(Debug, Clone, Deserialize)]
pub struct ResolveQueued {
    pub id: i64,
    pub approve: bool,
    #[serde(default)]
    pub reason: String,
}

/// Ask the muted/excluded/subscribed flags for a thread (#65).
#[derive(Debug, Clone, Deserialize)]
pub struct QueryThreadState {
    pub channel_id: String,
    pub thread_ts: String,
}

/// Which of `ts` (in `channel_id`) are in the DB — for the in-page backed-up indicator.
#[derive(Debug, Clone, Deserialize)]
pub struct QueryStored {
    pub channel_id: String,
    #[serde(default)]
    pub ts: Vec<String>,
}

/// A governance action issued from the popup (#57). `action` selects the daemon handler
/// (`set_mute` | `set_visibility` | `forget`); `args` carries its parameters.
#[derive(Debug, Clone, Deserialize)]
pub struct DataActionFrame {
    pub action: String,
    #[serde(default)]
    pub args: serde_json::Value,
}

/// Result of a relayed command, keyed by the daemon-assigned `id`.
#[derive(Debug, Clone, Deserialize)]
pub struct CommandResult {
    pub id: u64,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Hello {
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub url: String,
    /// Extension's wire-contract version. 0 if an older extension omits it.
    #[serde(default)]
    pub protocol_version: u32,
    /// Shared auth token (#93). The daemon closes the connection unless the first hello carries the
    /// matching token. Empty when an older/misconfigured client omits it.
    #[serde(default)]
    pub token: String,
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
    /// File/snippet attachments on the message (#34). Empty for older extensions.
    #[serde(default)]
    pub files: Vec<IngestFile>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IngestReactionInline {
    pub emoji: String,
    #[serde(default = "one")]
    pub count: i64,
}

/// One file/snippet attachment scraped from a message (#34). Metadata only — no bytes.
#[derive(Debug, Clone, Deserialize)]
pub struct IngestFile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub mimetype: String,
    #[serde(default)]
    pub thumb_url: String,
    #[serde(default)]
    pub is_snippet: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IngestThread {
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    pub thread_ts: String,
    #[serde(default)]
    pub replies: Vec<ThreadReply>,
    /// Where the frame was scraped from. `"threads_page"` marks the aggregated Threads view,
    /// which only shows threads the user follows — the daemon auto-subscribes those. Absent for
    /// flexpane/channel scrapes (additive, so no PROTOCOL_VERSION bump).
    #[serde(default)]
    pub source: Option<String>,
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
    /// File/snippet attachments on this reply (#34).
    #[serde(default)]
    pub files: Vec<IngestFile>,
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
    Ack(AckData),
    Pong,
    Alert(AlertPush),
    /// Ask the extension to perform an action and reply with a `command_result` (#9).
    Command(Command),
    /// Reply to `query_stored`: the subset of the queried ts that are in the DB (#58).
    StoredResult(StoredResult),
    /// Reply to `query_thread_state`: a thread's governance flags (#65).
    ThreadState(ThreadStateResult),
    /// Reply to `query_stats`: store metrics (#69).
    Stats(StatsResult),
    /// Reply to `query_data_stats`: per-channel storage breakdown (#115).
    DataStats(DataStatsResult),
    /// Reply to `query_queued` / pushed after `resolve_queued` (#89): writes awaiting approval.
    QueuedList(QueuedList),
}

/// Reply to `query_data_stats` (#115): one entry per channel, heaviest first.
#[derive(Debug, Clone, Serialize)]
pub struct DataStatsResult {
    pub channels: Vec<ChannelStorage>,
}

/// Per-channel storage breakdown (#115). `bytes` is an approximate lower bound (message text +
/// raw_json lengths); file blobs on disk are not counted.
#[derive(Debug, Clone, Serialize)]
pub struct ChannelStorage {
    pub channel_id: String,
    pub name: String,
    pub messages: i64,
    pub threads: i64,
    pub users: i64,
    pub files: i64,
    pub bytes: i64,
}

/// The approval queue (#89), oldest first. `ttl_secs` lets the popup show time-to-expiry.
#[derive(Debug, Clone, Serialize)]
pub struct QueuedList {
    pub items: Vec<QueuedWrite>,
    pub ttl_secs: i64,
}

/// One write awaiting human approval (#89). No args payload — the popup shows intent
/// (who/where/what); the daemon keeps the executable args server-side.
#[derive(Debug, Clone, Serialize)]
pub struct QueuedWrite {
    pub id: i64,
    pub action: String,
    pub channel: String,
    pub text: String,
    /// Proposing agent (#88 attribution), empty if the session was unnamed.
    pub agent: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsResult {
    pub messages: i64,
    pub channels: i64,
    pub threads: i64,
    pub watched: i64,
    pub files: i64,
    pub files_downloaded: i64,
    pub alerts: i64,
    pub db_bytes: u64,
    /// Epoch seconds of the most recent message ingest, 0 if none (#73).
    pub last_ingest_ts: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoredResult {
    pub channel_id: String,
    pub stored: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadStateResult {
    pub channel_id: String,
    pub thread_ts: String,
    pub muted: bool,
    pub excluded: bool,
    pub subscribed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Command {
    pub id: u64,
    pub action: String,
    pub args: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct AckData {
    /// Daemon's wire-contract version, so the extension can detect a mismatch.
    pub protocol_version: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlertPush {
    pub rule_id: Option<i64>,
    pub title: String,
    pub summary: String,
    pub channel_id: String,
    pub ts: String,
}
