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
            if !filter.is_empty() && filter != event.channel_id && filter != event.channel_name {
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
            "reaction" => event.kind == EventKind::Reaction || event.kind == EventKind::ThreadReply,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(kind: &str, pattern: &str) -> AlertRule {
        AlertRule {
            id: 1,
            kind: kind.into(),
            pattern: pattern.into(),
            channel_filter: None,
            enabled: 1,
        }
    }

    fn msg<'a>(text: &'a str) -> Event<'a> {
        Event {
            channel_id: "C1",
            channel_name: "general",
            ts: "1.0",
            user: "alice",
            text,
            kind: EventKind::Message,
        }
    }

    #[test]
    fn keyword_is_case_insensitive() {
        assert_eq!(
            evaluate(&msg("Time to DEPLOY"), &[rule("keyword", "deploy")]).len(),
            1
        );
        assert_eq!(
            evaluate(&msg("nothing here"), &[rule("keyword", "deploy")]).len(),
            0
        );
    }

    #[test]
    fn empty_keyword_never_fires() {
        assert_eq!(evaluate(&msg("anything"), &[rule("keyword", "")]).len(), 0);
    }

    #[test]
    fn regex_matches_and_bad_regex_is_inert() {
        assert_eq!(
            evaluate(&msg("err 500"), &[rule("regex", r"\d{3}")]).len(),
            1
        );
        assert_eq!(
            evaluate(&msg("err 500"), &[rule("regex", r"(unclosed")]).len(),
            0
        );
    }

    #[test]
    fn mention_handle_vs_any() {
        assert_eq!(
            evaluate(&msg("ping @cody now"), &[rule("mention", "@cody")]).len(),
            1
        );
        assert_eq!(
            evaluate(&msg("ping @bob now"), &[rule("mention", "cody")]).len(),
            0
        );
        // empty pattern => any '@'
        assert_eq!(evaluate(&msg("hi @here"), &[rule("mention", "")]).len(), 1);
        assert_eq!(
            evaluate(&msg("no at sign"), &[rule("mention", "")]).len(),
            0
        );
    }

    #[test]
    fn channel_rule_fires_only_on_messages() {
        let r = [rule("channel", "")];
        assert_eq!(evaluate(&msg("hello"), &r).len(), 1);
        let mut reaction = msg("hello");
        reaction.kind = EventKind::Reaction;
        assert_eq!(evaluate(&reaction, &r).len(), 0);
    }

    #[test]
    fn reaction_rule_fires_on_reaction_and_thread_reply() {
        let r = [rule("reaction", "")];
        let mut e = msg(":wave:");
        e.kind = EventKind::Reaction;
        assert_eq!(evaluate(&e, &r).len(), 1);
        e.kind = EventKind::ThreadReply;
        assert_eq!(evaluate(&e, &r).len(), 1);
        e.kind = EventKind::Message;
        assert_eq!(evaluate(&e, &r).len(), 0);
    }

    #[test]
    fn channel_filter_scopes_matches() {
        let mut r = rule("keyword", "deploy");
        r.channel_filter = Some("other".into());
        assert_eq!(evaluate(&msg("deploy now"), &[r]).len(), 0);
    }

    #[test]
    fn disabled_rule_never_fires() {
        let mut r = rule("keyword", "deploy");
        r.enabled = 0;
        assert_eq!(evaluate(&msg("deploy now"), &[r]).len(), 0);
    }
}
