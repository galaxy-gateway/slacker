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
}

impl Decision {
    fn blocked(reason: impl Into<String>) -> Self {
        Decision {
            allow: false,
            dry_run: false,
            status: "blocked",
            reason: reason.into(),
        }
    }
}

/// Substrings that indicate a broadcast mention.
const BROADCASTS: [&str; 3] = ["@channel", "@here", "@everyone"];

/// Evaluate policy. `recent_count` = writes recorded (non-blocked) in the trailing rate window.
pub fn evaluate(channel: &str, text: &str, cfg: &WriteConfig, recent_count: i64) -> Decision {
    // Default-deny: writes must be explicitly enabled.
    if !cfg.enabled {
        return Decision::blocked("writes are disabled (enable in the extension popup)");
    }

    // Block broadcast mentions unless explicitly allowed.
    if cfg.block_broadcast {
        let lower = text.to_lowercase();
        if let Some(b) = BROADCASTS.iter().find(|b| lower.contains(*b)) {
            return Decision::blocked(format!("broadcast mention {b} is blocked by policy"));
        }
    }

    // Channel allowlist (empty = any channel allowed once enabled).
    if !cfg.allowlist.is_empty() && !cfg.allowlist.iter().any(|c| c == channel) {
        return Decision::blocked(format!("channel '{channel}' is not in the write allowlist"));
    }

    // Rate limit.
    if cfg.rate_per_min > 0 && recent_count >= cfg.rate_per_min {
        return Decision::blocked(format!("rate limit reached ({}/min)", cfg.rate_per_min));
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled() -> WriteConfig {
        WriteConfig {
            enabled: true,
            dry_run: false,
            ..Default::default()
        }
    }

    #[test]
    fn disabled_by_default() {
        let d = evaluate("C1", "hi", &WriteConfig::default(), 0);
        assert!(!d.allow);
        assert_eq!(d.status, "blocked");
    }

    #[test]
    fn dry_run_allows_but_marks() {
        let cfg = WriteConfig {
            dry_run: true,
            ..enabled()
        };
        let d = evaluate("C1", "hi", &cfg, 0);
        assert!(d.allow && d.dry_run);
        assert_eq!(d.status, "dry_run");
    }

    #[test]
    fn broadcasts_blocked() {
        assert!(!evaluate("C1", "hey @channel ship", &enabled(), 0).allow);
        assert!(!evaluate("C1", "@HERE now", &enabled(), 0).allow);
        // allowed when policy disables the block
        let cfg = WriteConfig {
            block_broadcast: false,
            ..enabled()
        };
        assert!(evaluate("C1", "@channel", &cfg, 0).allow);
    }

    #[test]
    fn allowlist_scopes_channels() {
        let cfg = WriteConfig {
            allowlist: vec!["C1".into()],
            ..enabled()
        };
        assert!(evaluate("C1", "hi", &cfg, 0).allow);
        assert!(!evaluate("C2", "hi", &cfg, 0).allow);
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
        assert!(evaluate("C1", "hi", &cfg, 2).allow);
        assert!(!evaluate("C1", "hi", &cfg, 3).allow);
    }
}
