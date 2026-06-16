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

/// A file/snippet attachment on a message (#34). Metadata only — no bytes (download is #35).
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct FileRow {
    pub channel_id: String,
    pub ts: String,
    pub name: String,
    pub url: String,
    pub mimetype: String,
    pub thumb_url: String,
    pub is_snippet: bool,
    pub ingested_at: i64,
    /// Local path once the bytes have been downloaded (#35); empty if not downloaded.
    #[serde(default)]
    pub local_path: String,
}

/// Background re-scrape policy for watched (subscribed) threads. Off by default; set from the popup
/// and durable in `settings`, so the daemon timer keeps capturing watched threads without an env
/// var. Only reaches threads in the open channel — pair with the rotator for multi-channel coverage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RescrapeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_rescrape_secs")]
    pub interval_secs: i64,
}

impl Default for RescrapeConfig {
    fn default() -> Self {
        RescrapeConfig {
            enabled: false,
            interval_secs: default_rescrape_secs(),
        }
    }
}

fn default_rescrape_secs() -> i64 {
    300
}

/// Automatic retention policy (#59). Off by default (both 0). Age purges messages by `ingested_at`;
/// the file cap evicts oldest downloaded blobs (keeping metadata) once total bytes exceed it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RetentionConfig {
    #[serde(default)]
    pub max_age_days: i64,
    #[serde(default)]
    pub max_file_bytes: i64,
}

/// Row counts removed (or that would be removed, for a dry run) by a hard purge (#56).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct PurgeCounts {
    pub messages: i64,
    pub reactions: i64,
    pub threads: i64,
    pub files: i64,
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

/// A first-class thread from the `threads` registry (#30). Unlike `ThreadInfo` (derived ad hoc by
/// grouping messages), this is a persisted row the daemon maintains, with a `subscribed` flag for
/// auto-follow (#31/#32) and timestamps for new-since-seen state (#33).
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Thread {
    pub channel_id: String,
    pub root_ts: String,
    pub reply_count: i64,
    pub last_ts: String,
    pub participants: String,
    pub root_text: String,
    pub subscribed: bool,
    pub first_seen: i64,
    pub last_updated: i64,
}

/// Derived thread state for agents (#33): registry rollup plus `resolved` (heuristic — a check-mark
/// reaction on the root), `new_reply_count` (replies newer than `last_seen_ts`), and the seen
/// marker. Returned by `list_threads`/`get_thread`.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ThreadState {
    pub root_ts: String,
    pub reply_count: i64,
    pub last_ts: String,
    pub participants: String,
    pub root_text: String,
    pub subscribed: bool,
    pub resolved: bool,
    pub new_reply_count: i64,
    pub last_seen_ts: String,
    /// Soft-excluded from default MCP reads (#54). Rows are kept; this only hides them.
    pub excluded: bool,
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

/// Per-tool override (#90). Absent fields inherit the global policy.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolPolicy {
    /// confirm | queue | auto; empty/unknown = inherit global mode.
    #[serde(default)]
    pub mode: String,
    /// None = inherit global allowlist; Some(vec![]) = any channel for this tool.
    #[serde(default)]
    pub allowlist: Option<Vec<String>>,
}

/// Write-as-user policy (#22). Defaults are deliberately safe: writes off, dry-run on,
/// broadcasts blocked. Persisted as JSON in `settings['write_config']`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub dry_run: bool,
    /// Channel ids/names writes are allowed in. Empty = any channel (once `enabled`).
    #[serde(default)]
    pub allowlist: Vec<String>,
    #[serde(default = "default_true")]
    pub block_broadcast: bool,
    #[serde(default = "default_rate")]
    pub rate_per_min: i64,
    /// Skip the in-page confirm dialog before each write. Off by default: the confirm is the
    /// last human checkpoint. When on, gated writes execute immediately (fast, no relay timeout).
    /// Legacy (#89): superseded by `mode`; kept so stored configs and older popups keep working.
    #[serde(default)]
    pub skip_confirm: bool,
    /// Write-policy mode (#89): `confirm` = in-page dialog per write; `queue` = gated writes park
    /// as status `queued` for human approval in the popup; `auto` = gate-only, no human step.
    /// Empty = derive from legacy `skip_confirm` (true → auto, else confirm).
    #[serde(default)]
    pub mode: String,
    /// How long a queued write may wait for approval before expiring (#89). A stale reply is
    /// worse than none — expiry forces the agent to re-propose with fresh context.
    #[serde(default = "default_queue_ttl")]
    pub queue_ttl_secs: i64,
    /// Per-tool overrides (#90). Absent = empty map; missing keys inherit global policy.
    #[serde(default)]
    pub tools: std::collections::HashMap<String, ToolPolicy>,
}

impl WriteConfig {
    /// The effective mode (#89), resolving the legacy `skip_confirm` flag for configs stored
    /// before `mode` existed: skip_confirm=true → `auto`, else `confirm`.
    pub fn effective_mode(&self) -> &str {
        match self.mode.as_str() {
            "confirm" | "queue" | "auto" => &self.mode,
            _ => {
                if self.skip_confirm {
                    "auto"
                } else {
                    "confirm"
                }
            }
        }
    }

    /// Resolved mode for a specific tool (#90). Returns (mode_str, source) where source is
    /// "tool" when the tool has an explicit valid mode override, "global" otherwise.
    pub fn mode_for(&self, tool: &str) -> (&str, &'static str) {
        if let Some(tp) = self.tools.get(tool) {
            match tp.mode.as_str() {
                "confirm" | "queue" | "auto" => return (&tp.mode, "tool"),
                _ => {}
            }
        }
        (self.effective_mode(), "global")
    }

    /// Resolved allowlist for a specific tool (#90). Returns (allowlist, source) where source
    /// is "tool" when the tool has an explicit allowlist (Some), "global" otherwise.
    pub fn allowlist_for(&self, tool: &str) -> (&[String], &'static str) {
        if let Some(tp) = self.tools.get(tool) {
            if let Some(ref al) = tp.allowlist {
                return (al.as_slice(), "tool");
            }
        }
        (self.allowlist.as_slice(), "global")
    }
}

impl Default for WriteConfig {
    fn default() -> Self {
        WriteConfig {
            enabled: false,
            dry_run: true,
            allowlist: Vec::new(),
            block_broadcast: true,
            rate_per_min: default_rate(),
            skip_confirm: false,
            mode: String::new(),
            queue_ttl_secs: default_queue_ttl(),
            tools: std::collections::HashMap::new(),
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_rate() -> i64 {
    10
}
fn default_queue_ttl() -> i64 {
    86_400 // 24h
}

/// One row of the outbound write audit log (#22).
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct OutboundAction {
    pub id: i64,
    pub action: String,
    pub channel: Option<String>,
    pub text: Option<String>,
    pub status: String,
    pub reason: String,
    /// Attribution (#88): friendly agent name (SLACKER_AGENT_NAME) and per-process session id of
    /// the caller. Both empty on pre-attribution rows.
    pub agent: String,
    pub session_id: String,
    /// Full write args as JSON (#89), kept only for `queued` rows so approval can execute the
    /// exact proposed action later. Empty for non-queued rows.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub args_json: String,
    pub created_at: i64,
}

/// A goal in the registry (#82, Phase 8): what the user/agent is trying to accomplish, used as the
/// relevance yardstick for triage and goal-scoped rules. `priority` mirrors the issue p-labels
/// (0 = highest). No pattern field — semantic matching is the agent's job, the table stays dumb.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Goal {
    pub id: i64,
    pub title: String,
    pub description: String,
    pub priority: i64,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Per-message triage decision (#83, Phase 8). One current row per message; history lives in the
/// decision log (#84).
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MessageTriage {
    pub channel_id: String,
    pub ts: String,
    pub status: String,
    pub goal_id: Option<i64>,
    pub reason: String,
    pub decided_by: String,
    pub decided_at: i64,
}

/// One row of the agent decision log (#84, Phase 8): append-only history of why the agent acted.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct AgentDecision {
    pub id: i64,
    pub channel_id: String,
    pub ts: String,
    pub goal_id: Option<i64>,
    pub action: String,
    pub reason: String,
    pub decided_by: String,
    pub created_at: i64,
}

/// One ranked triage-queue row (#87): a message plus the strongest signal that put it in the
/// queue. rank: 1 = unacknowledged alert, 2 = mention of the user, 3 = new reply in a watched or
/// participated thread, 4 = new root message. The `source` label is derived from rank at the MCP
/// layer.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct QueueItem {
    pub id: i64,
    pub channel_id: String,
    pub ts: String,
    pub user: String,
    pub text: String,
    pub thread_ts: Option<String>,
    pub permalink: Option<String>,
    pub ingested_at: i64,
    pub rank: i64,
}

/// Cheap pending-work tally for scheduled autonomous runs (#92). `queue` = size of the ranked
/// triage queue since the cursor; `alerts`/`mentions` break out the two strongest signals; the
/// caller exits immediately when all are zero. `since_cursor_ts` echoes the cursor the counts used.
#[derive(Debug, Clone, Serialize)]
pub struct PendingCount {
    pub queue: i64,
    pub alerts: i64,
    pub mentions: i64,
    pub since_cursor_ts: i64,
}

/// Triage status enum (#83). Parsed from MCP input so unknown statuses are rejected before any
/// write. Stored as its canonical snake_case string. `irrelevant` and `handled` are the ones the
/// read tools (#85) exclude by default; the rest stay in the active view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageStatus {
    Irrelevant,
    Handled,
    NeedsAction,
    Delegated,
    Watching,
}

impl TriageStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TriageStatus::Irrelevant => "irrelevant",
            TriageStatus::Handled => "handled",
            TriageStatus::NeedsAction => "needs_action",
            TriageStatus::Delegated => "delegated",
            TriageStatus::Watching => "watching",
        }
    }
}

impl std::str::FromStr for TriageStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "irrelevant" => Ok(TriageStatus::Irrelevant),
            "handled" => Ok(TriageStatus::Handled),
            "needs_action" => Ok(TriageStatus::NeedsAction),
            "delegated" => Ok(TriageStatus::Delegated),
            "watching" => Ok(TriageStatus::Watching),
            other => Err(format!(
                "unknown triage status '{other}' (expected: irrelevant | handled | needs_action | delegated | watching)"
            )),
        }
    }
}
