//! slacker-daemon — always-on WebSocket server. Ingests scraped Slack data from the Chrome
//! extension, persists to SQLite, runs the alert engine, and pushes alerts back to the extension.

use std::sync::Arc;

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use slacker::alerts::{self, Event, EventKind};
use slacker::db::{self, Db};
use slacker::models::AlertRule;
use slacker::protocol::{AckData, AlertPush, Inbound, Outbound, PROTOCOL_VERSION};

struct State {
    db: Db,
    rules: RwLock<Vec<AlertRule>>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "slacker=info,slacker_daemon=info".into()),
        )
        .init();

    let path = slacker::db_path();
    tracing::info!(db = %path.display(), "opening database");
    let db = db::open(&path).await?;
    let rules = db::load_rules(&db).await.unwrap_or_default();
    let state = Arc::new(State {
        db,
        rules: RwLock::new(rules),
    });

    let addr = std::env::var("SLACKER_WS_ADDR").unwrap_or_else(|_| "127.0.0.1:8765".into());
    let listener = TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "listening ws://{addr}");

    loop {
        let (stream, peer) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_conn(stream, state).await {
                tracing::warn!(%peer, error = %e, "connection ended");
            }
        });
    }
}

async fn handle_conn(stream: TcpStream, state: Arc<State>) -> Result<()> {
    let ws = tokio_tungstenite::accept_async(stream).await?;
    let (mut tx, mut rx) = ws.split();
    tracing::info!("extension connected");

    while let Some(frame) = rx.next().await {
        let frame = frame?;
        let text = match frame {
            WsMessage::Text(t) => t,
            WsMessage::Ping(p) => {
                tx.send(WsMessage::Pong(p)).await.ok();
                continue;
            }
            WsMessage::Close(_) => break,
            _ => continue,
        };

        let inbound: Inbound = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!(error = %e, "bad frame");
                continue;
            }
        };

        for out in process(&state, inbound).await {
            let json = serde_json::to_string(&out)?;
            tx.send(WsMessage::Text(json)).await.ok();
        }
    }
    Ok(())
}

/// Handle one inbound frame; returns frames to send back to the extension.
async fn process(state: &Arc<State>, inbound: Inbound) -> Vec<Outbound> {
    match inbound {
        Inbound::Ping => vec![Outbound::Pong],

        Inbound::Hello(h) => {
            if h.protocol_version != PROTOCOL_VERSION {
                tracing::warn!(
                    extension = h.protocol_version,
                    daemon = PROTOCOL_VERSION,
                    "protocol version mismatch — extension may be stale; update it"
                );
            }
            tracing::info!(workspace = %h.workspace, protocol = h.protocol_version, "hello");
            vec![Outbound::Ack(AckData {
                protocol_version: PROTOCOL_VERSION,
            })]
        }

        Inbound::SetRules(s) => {
            if let Err(e) = db::replace_rules(&state.db, &s.rules).await {
                tracing::warn!(error = %e, "replace_rules failed");
            }
            let reloaded = db::load_rules(&state.db).await.unwrap_or_default();
            *state.rules.write().await = reloaded;
            tracing::info!(count = s.rules.len(), "rules updated");
            vec![Outbound::Ack(AckData {
                protocol_version: PROTOCOL_VERSION,
            })]
        }

        Inbound::Message(m) => {
            db::upsert_channel(&state.db, &m.channel_id, &m.channel_name, "")
                .await
                .ok();
            let raw = serde_json::to_string(&serde_json::json!({
                "user": m.user, "text": m.text, "reactions": m.reactions.len()
            }))
            .unwrap_or_default();
            db::upsert_message(
                &state.db,
                &m.channel_id,
                &m.ts,
                &m.user,
                &m.text,
                m.thread_ts.as_deref(),
                m.permalink.as_deref(),
                &raw,
            )
            .await
            .ok();
            for r in &m.reactions {
                db::upsert_reaction(&state.db, &m.channel_id, &m.ts, &r.emoji, "", r.count)
                    .await
                    .ok();
            }

            let event = Event {
                channel_id: &m.channel_id,
                channel_name: &m.channel_name,
                ts: &m.ts,
                user: &m.user,
                text: &m.text,
                kind: EventKind::Message,
            };
            fire_alerts(state, &event).await
        }

        Inbound::Thread(t) => {
            db::upsert_channel(&state.db, &t.channel_id, &t.channel_name, "")
                .await
                .ok();
            let mut pushes = Vec::new();
            for reply in &t.replies {
                db::upsert_message(
                    &state.db,
                    &t.channel_id,
                    &reply.ts,
                    &reply.user,
                    &reply.text,
                    Some(&t.thread_ts),
                    None,
                    "",
                )
                .await
                .ok();
                let event = Event {
                    channel_id: &t.channel_id,
                    channel_name: &t.channel_name,
                    ts: &reply.ts,
                    user: &reply.user,
                    text: &reply.text,
                    kind: EventKind::ThreadReply,
                };
                pushes.extend(fire_alerts(state, &event).await);
            }
            pushes
        }

        Inbound::Reaction(r) => {
            db::upsert_reaction(&state.db, &r.channel_id, &r.ts, &r.emoji, &r.user, r.count)
                .await
                .ok();
            let text = format!(":{}:", r.emoji);
            let event = Event {
                channel_id: &r.channel_id,
                channel_name: &r.channel_id,
                ts: &r.ts,
                user: &r.user,
                text: &text,
                kind: EventKind::Reaction,
            };
            fire_alerts(state, &event).await
        }
    }
}

/// Evaluate rules for an event, persist any matches, and return alert pushes.
async fn fire_alerts(state: &Arc<State>, event: &Event<'_>) -> Vec<Outbound> {
    let rules = state.rules.read().await;
    let matches = alerts::evaluate(event, &rules);
    let mut out = Vec::new();
    for m in matches {
        db::insert_alert(&state.db, m.rule_id, event.channel_id, event.ts, &m.summary)
            .await
            .ok();
        out.push(Outbound::Alert(AlertPush {
            rule_id: m.rule_id,
            title: m.title,
            summary: m.summary,
            channel_id: event.channel_id.to_string(),
            ts: event.ts.to_string(),
        }));
    }
    out
}
