//! Alert rule evaluation. Runs in the daemon on each ingested message/reaction/thread reply.

use regex::Regex;

use crate::models::AlertRule;

/// A concrete thing to evaluate rules against.
pub struct Event<'a> {
    pub channel_id: &'a str,
    pub channel_name: &'a str,
    pub ts: &'a str,
    pub user: &'a str,
    pub text: &'a str,
    pub kind: EventKind,
}

#[derive(PartialEq)]
pub enum EventKind {
    Message,
    ThreadReply,
    Reaction,
}

/// A rule match, ready to persist + push to the extension.
pub struct Match {
    pub rule_id: Option<i64>,
    pub title: String,
    pub summary: String,
}

/// Evaluate all enabled rules against an event. Returns one Match per fired rule.
pub fn evaluate(event: &Event, rules: &[AlertRule]) -> Vec<Match> {
    let mut out = Vec::new();
    for rule in rules {
        if rule.enabled == 0 {
            continue;
        }
        if let Some(ref filter) = rule.channel_filter {
            if !filter.is_empty()
                && filter != event.channel_id
                && filter != event.channel_name
            {
                continue;
            }
        }
        let fired = match rule.kind.as_str() {
            "keyword" => {
                !rule.pattern.is_empty()
                    && event
                        .text
                        .to_lowercase()
                        .contains(&rule.pattern.to_lowercase())
            }
            "regex" => Regex::new(&rule.pattern)
                .map(|re| re.is_match(event.text))
                .unwrap_or(false),
            "mention" => {
                // Pattern is the handle to watch (e.g. "@cody" or "cody"). Empty = any mention.
                let needle = rule.pattern.trim_start_matches('@').to_lowercase();
                if needle.is_empty() {
                    event.text.contains('@')
                } else {
                    event.text.to_lowercase().contains(&needle)
                }
            }
            "channel" => event.kind == EventKind::Message,
            "reaction" => {
                event.kind == EventKind::Reaction || event.kind == EventKind::ThreadReply
            }
            _ => false,
        };
        if fired {
            let snippet: String = event.text.chars().take(140).collect();
            out.push(Match {
                rule_id: if rule.id > 0 { Some(rule.id) } else { None },
                title: format!("#{} — {}", event.channel_name, rule.kind),
                summary: if snippet.is_empty() {
                    format!("{} in #{}", label(&event.kind), event.channel_name)
                } else {
                    format!("{}: {}", event.user, snippet)
                },
            });
        }
    }
    out
}

fn label(kind: &EventKind) -> &'static str {
    match kind {
        EventKind::Message => "message",
        EventKind::ThreadReply => "thread reply",
        EventKind::Reaction => "reaction",
    }
}
