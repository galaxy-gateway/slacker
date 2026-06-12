//! Write-as-user safety policy (#22). Pure function over a `WriteConfig` + recent-action count:
//! decides whether an outbound write may proceed, and whether it is a dry run. Every write tool
//! (#23/#24) must route through this before touching Slack; the daemon records the outcome.

use crate::models::WriteConfig;

/// Outcome of a policy check.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    /// May the action proceed to the extension at all?
    pub allow: bool,
    /// If allowed, is it a dry run (compute the action, do NOT send)?
    pub dry_run: bool,
    /// Audit status to record: "blocked" | "dry_run" | "proposed".
    pub status: &'static str,
    /// Human-readable explanation (always set; the "why" for blocks).
    pub reason: String,
    /// Resolved effective mode for this action (#90): confirm | queue | auto.
    pub mode: String,
    /// Which level resolved the mode (#90): "tool" or "global".
    pub decided_by: &'static str,
}

impl Decision {
    fn blocked(reason: impl Into<String>, mode: String, decided_by: &'static str) -> Self {
        Decision {
            allow: false,
            dry_run: false,
            status: "blocked",
            reason: reason.into(),
            mode,
            decided_by,
        }
    }
}

/// Substrings that indicate a broadcast mention.
const BROADCASTS: [&str; 3] = ["@channel", "@here", "@everyone"];

/// Evaluate policy for a named action (#90). `recent_count` = writes recorded (non-blocked)
/// in the trailing rate window.
pub fn evaluate(
    action: &str,
    channel: &str,
    text: &str,
    cfg: &WriteConfig,
    recent_count: i64,
) -> Decision {
    let (mode, mode_src) = cfg.mode_for(action);
    let mode = mode.to_string();

    // Default-deny: writes must be explicitly enabled.
    if !cfg.enabled {
        return Decision::blocked(
            "writes are disabled (enable in the extension popup)",
            mode,
            mode_src,
        );
    }

    // Block broadcast mentions unless explicitly allowed.
    if cfg.block_broadcast {
        let lower = text.to_lowercase();
        if let Some(b) = BROADCASTS.iter().find(|b| lower.contains(*b)) {
            return Decision::blocked(
                format!("broadcast mention {b} is blocked by policy"),
                mode,
                mode_src,
            );
        }
    }

    // Channel allowlist: per-tool if present, else global (#90).
    let (allowlist, al_src) = cfg.allowlist_for(action);
    if !allowlist.is_empty() && !allowlist.iter().any(|c| c == channel) {
        let reason = if al_src == "tool" {
            format!("channel '{channel}' is not in the {action} allowlist")
        } else {
            format!("channel '{channel}' is not in the write allowlist")
        };
        return Decision::blocked(reason, mode, al_src);
    }

    // Rate limit (global — the window bounds total throughput regardless of tool).
    if cfg.rate_per_min > 0 && recent_count >= cfg.rate_per_min {
        return Decision::blocked(
            format!("rate limit reached ({}/min)", cfg.rate_per_min),
            mode,
            mode_src,
        );
    }

    Decision {
        allow: true,
        dry_run: cfg.dry_run,
        status: if cfg.dry_run { "dry_run" } else { "proposed" },
        reason: if cfg.dry_run {
            "dry run — action computed, not sent".into()
        } else {
            "approved by policy".into()
        },
        mode,
        decided_by: mode_src,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ToolPolicy;
    use std::collections::HashMap;

    fn enabled() -> WriteConfig {
        WriteConfig {
            enabled: true,
            dry_run: false,
            ..Default::default()
        }
    }

    // ── existing scenarios through the new signature ────────────────────────

    #[test]
    fn disabled_by_default() {
        let d = evaluate("send_message", "C1", "hi", &WriteConfig::default(), 0);
        assert!(!d.allow);
        assert_eq!(d.status, "blocked");
        assert_eq!(d.decided_by, "global");
    }

    #[test]
    fn dry_run_allows_but_marks() {
        let cfg = WriteConfig {
            dry_run: true,
            ..enabled()
        };
        let d = evaluate("send_message", "C1", "hi", &cfg, 0);
        assert!(d.allow && d.dry_run);
        assert_eq!(d.status, "dry_run");
    }

    #[test]
    fn broadcasts_blocked() {
        assert!(!evaluate("send_message", "C1", "hey @channel ship", &enabled(), 0).allow);
        assert!(!evaluate("send_message", "C1", "@HERE now", &enabled(), 0).allow);
        // allowed when policy disables the block
        let cfg = WriteConfig {
            block_broadcast: false,
            ..enabled()
        };
        assert!(evaluate("send_message", "C1", "@channel", &cfg, 0).allow);
    }

    #[test]
    fn allowlist_scopes_channels() {
        let cfg = WriteConfig {
            allowlist: vec!["C1".into()],
            ..enabled()
        };
        assert!(evaluate("send_message", "C1", "hi", &cfg, 0).allow);
        assert!(!evaluate("send_message", "C2", "hi", &cfg, 0).allow);
    }

    #[test]
    fn effective_mode_resolves_legacy_skip_confirm() {
        // Explicit mode wins.
        let cfg = WriteConfig {
            mode: "queue".into(),
            skip_confirm: true,
            ..enabled()
        };
        assert_eq!(cfg.effective_mode(), "queue");
        // Legacy configs without mode: skip_confirm=true → auto, else confirm.
        let auto = WriteConfig {
            skip_confirm: true,
            ..enabled()
        };
        assert_eq!(auto.effective_mode(), "auto");
        assert_eq!(enabled().effective_mode(), "confirm");
        // Unknown mode string falls back to the legacy derivation, not garbage.
        let junk = WriteConfig {
            mode: "yolo".into(),
            ..enabled()
        };
        assert_eq!(junk.effective_mode(), "confirm");
    }

    #[test]
    fn rate_limit_blocks() {
        let cfg = WriteConfig {
            rate_per_min: 3,
            ..enabled()
        };
        assert!(evaluate("send_message", "C1", "hi", &cfg, 2).allow);
        assert!(!evaluate("send_message", "C1", "hi", &cfg, 3).allow);
    }

    // ── per-tool mode overrides (#90) ───────────────────────────────────────

    #[test]
    fn empty_tools_map_identical_behavior() {
        // With no tool entries the behavior must be identical to before the feature.
        let cfg = WriteConfig {
            allowlist: vec!["C1".into()],
            rate_per_min: 3,
            ..enabled()
        };
        assert!(evaluate("send_message", "C1", "hi", &cfg, 0).allow);
        assert!(!evaluate("send_message", "C2", "hi", &cfg, 0).allow);
        assert!(!evaluate("send_message", "C1", "hi", &cfg, 3).allow);
        // mode falls back to global
        let d = evaluate("send_message", "C1", "hi", &cfg, 0);
        assert_eq!(d.decided_by, "global");
    }

    #[test]
    fn tool_mode_override_wins_over_global() {
        // global mode=queue, add_reaction mode=auto → decision.mode auto, decided_by tool
        let mut tools = HashMap::new();
        tools.insert(
            "add_reaction".into(),
            ToolPolicy {
                mode: "auto".into(),
                allowlist: None,
            },
        );
        let cfg = WriteConfig {
            mode: "queue".into(),
            tools,
            ..enabled()
        };
        let d = evaluate("add_reaction", "C1", "thumbsup", &cfg, 0);
        assert!(d.allow);
        assert_eq!(d.mode, "auto");
        assert_eq!(d.decided_by, "tool");
    }

    #[test]
    fn missing_tool_entry_inherits_global_mode() {
        let cfg = WriteConfig {
            mode: "queue".into(),
            ..enabled()
        };
        let d = evaluate("add_reaction", "C1", "thumbsup", &cfg, 0);
        assert_eq!(d.mode, "queue");
        assert_eq!(d.decided_by, "global");
    }

    #[test]
    fn unknown_tool_mode_string_inherits_global() {
        let mut tools = HashMap::new();
        tools.insert(
            "send_message".into(),
            ToolPolicy {
                mode: "yolo".into(),
                allowlist: None,
            },
        );
        let cfg = WriteConfig {
            mode: "auto".into(),
            tools,
            ..enabled()
        };
        let d = evaluate("send_message", "C1", "hi", &cfg, 0);
        assert_eq!(d.mode, "auto");
        assert_eq!(d.decided_by, "global");
    }

    #[test]
    fn tool_allowlist_overrides_global() {
        // global allowlist [C1], send_message allowlist [C9]
        // send_message to C9 → allowed; send_message to C1 → blocked (send_message allowlist)
        // another tool to C1 → allowed (global allowlist permits it)
        let mut tools = HashMap::new();
        tools.insert(
            "send_message".into(),
            ToolPolicy {
                mode: String::new(),
                allowlist: Some(vec!["C9".into()]),
            },
        );
        let cfg = WriteConfig {
            allowlist: vec!["C1".into()],
            tools,
            ..enabled()
        };
        let ok = evaluate("send_message", "C9", "hi", &cfg, 0);
        assert!(ok.allow);
        let blocked = evaluate("send_message", "C1", "hi", &cfg, 0);
        assert!(!blocked.allow);
        assert!(
            blocked.reason.contains("send_message allowlist"),
            "reason was: {}",
            blocked.reason
        );
        // A tool with no entry uses the global allowlist; C1 is allowed there.
        let other = evaluate("add_reaction", "C1", "ok", &cfg, 0);
        assert!(other.allow);
    }

    #[test]
    fn some_empty_tool_allowlist_allows_any_channel() {
        // Some(vec![]) means open — even when global list is restrictive.
        let mut tools = HashMap::new();
        tools.insert(
            "send_message".into(),
            ToolPolicy {
                mode: String::new(),
                allowlist: Some(vec![]),
            },
        );
        let cfg = WriteConfig {
            allowlist: vec!["C1".into()],
            tools,
            ..enabled()
        };
        // Any channel is fine for send_message now.
        assert!(evaluate("send_message", "C99", "hi", &cfg, 0).allow);
        assert!(evaluate("send_message", "C1", "hi", &cfg, 0).allow);
        // Other tools still restricted to [C1].
        assert!(!evaluate("add_reaction", "C99", "ok", &cfg, 0).allow);
    }

    #[test]
    fn acceptance_config_issue_90() {
        // global mode=queue, add_reaction mode=auto,
        // send_message mode=queue + allowlist [#bot-sandbox]
        let mut tools = HashMap::new();
        tools.insert(
            "add_reaction".into(),
            ToolPolicy {
                mode: "auto".into(),
                allowlist: None,
            },
        );
        tools.insert(
            "send_message".into(),
            ToolPolicy {
                mode: "queue".into(),
                allowlist: Some(vec!["#bot-sandbox".into()]),
            },
        );
        let cfg = WriteConfig {
            mode: "queue".into(),
            tools,
            ..enabled()
        };

        // add_reaction → mode auto (tool override)
        let ar = evaluate("add_reaction", "#general", "thumbsup", &cfg, 0);
        assert_eq!(ar.mode, "auto");
        assert_eq!(ar.decided_by, "tool");

        // send_message to #bot-sandbox → allowed, mode queue
        let ok = evaluate("send_message", "#bot-sandbox", "hello", &cfg, 0);
        assert!(ok.allow);
        assert_eq!(ok.mode, "queue");

        // send_message to #general → blocked, reason names send_message allowlist
        let blocked = evaluate("send_message", "#general", "hello", &cfg, 0);
        assert!(!blocked.allow);
        assert!(
            blocked.reason.contains("send_message allowlist"),
            "reason was: {}",
            blocked.reason
        );
    }

    #[test]
    fn write_config_back_compat_no_tools_key() {
        // A JSON blob without the `tools` key must deserialize cleanly and behave identically
        // to a config with an empty tools map.
        let json = r#"{"enabled":true,"dry_run":false,"allowlist":[],"block_broadcast":true,"rate_per_min":10,"skip_confirm":false,"mode":"auto","queue_ttl_secs":86400}"#;
        let cfg: WriteConfig = serde_json::from_str(json).expect("deserialize without tools key");
        assert!(cfg.tools.is_empty());
        let d = evaluate("send_message", "C1", "hi", &cfg, 0);
        assert!(d.allow);
        assert_eq!(d.decided_by, "global");
        assert_eq!(d.mode, "auto");
    }
}
