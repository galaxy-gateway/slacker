//! slacker-mcp — stdio MCP server. Spawned per agent session by the MCP client (e.g. Claude
//! Code). Speaks JSON-RPC 2.0 over newline-delimited stdin/stdout and exposes read-only tools
//! over the SQLite DB that the always-on daemon fills.
//!
//! Hand-rolled (no SDK) to keep the dependency surface small and the protocol explicit.

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use slacker::db::{self, Db};

const PROTOCOL_VERSION: &str = "2024-11-05";

#[tokio::main]
async fn main() -> Result<()> {
    // Logs must go to stderr — stdout is the JSON-RPC channel.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "slacker=info,slacker_mcp=info".into()),
        )
        .init();

    let db = db::open(&slacker::db_path()).await?;

    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();

    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "non-JSON line");
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        tracing::debug!(%method, "request");

        // Notifications (no id) get no response.
        let response = match method {
            "initialize" => Some(ok(id, initialize_result())),
            "notifications/initialized" => None,
            "ping" => Some(ok(id, json!({}))),
            "tools/list" => Some(ok(id, json!({ "tools": tool_defs() }))),
            "tools/call" => Some(handle_tool_call(&db, id, &req).await),
            _ if id.is_some() => Some(err(id, -32601, "method not found")),
            _ => None,
        };

        if let Some(resp) = response {
            let mut s = serde_json::to_string(&resp)?;
            s.push('\n');
            stdout.write_all(s.as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

fn ok(id: Option<Value>, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn err(id: Option<Value>, code: i64, msg: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "slacker", "version": env!("CARGO_PKG_VERSION") }
    })
}

fn tool_defs() -> Value {
    json!([
        {
            "name": "list_channels",
            "description": "List Slack channels Slacker has observed, most-recently-seen first.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_channel_history",
            "description": "Recent messages in a channel (by id or name), newest first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": { "type": "string", "description": "channel id or name" },
                    "limit": { "type": "integer", "default": 50 },
                    "since": { "type": "integer", "description": "unix epoch; only messages ingested at/after" }
                },
                "required": ["channel"]
            }
        },
        {
            "name": "get_thread",
            "description": "All messages in a thread, given the channel and the thread root ts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": { "type": "string" },
                    "thread_ts": { "type": "string" }
                },
                "required": ["channel", "thread_ts"]
            }
        },
        {
            "name": "search_messages",
            "description": "Substring search over stored message text, optionally scoped to a channel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "channel": { "type": "string" },
                    "since": { "type": "integer" },
                    "limit": { "type": "integer", "default": 50 }
                },
                "required": ["query"]
            }
        },
        {
            "name": "list_alerts",
            "description": "Fired alerts, newest first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "since": { "type": "integer" },
                    "unacknowledged_only": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "get_recent_activity",
            "description": "Most recently ingested messages across all channels.",
            "inputSchema": {
                "type": "object",
                "properties": { "since": { "type": "integer" } }
            }
        }
    ])
}

async fn handle_tool_call(db: &Db, id: Option<Value>, req: &Value) -> Value {
    let params = req.get("params").cloned().unwrap_or(json!({}));
    let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));

    match dispatch(db, name, &args).await {
        Ok(value) => ok(
            id,
            json!({
                "content": [ { "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() } ]
            }),
        ),
        Err(e) => ok(
            id,
            json!({
                "content": [ { "type": "text", "text": format!("error: {e}") } ],
                "isError": true
            }),
        ),
    }
}

async fn dispatch(db: &Db, name: &str, args: &Value) -> Result<Value> {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|x| x.to_string());
    let i = |k: &str| args.get(k).and_then(|v| v.as_i64());
    let b = |k: &str| args.get(k).and_then(|v| v.as_bool()).unwrap_or(false);

    match name {
        "list_channels" => Ok(json!(db::list_channels(db).await?)),

        "get_channel_history" => {
            let channel = s("channel").ok_or_else(|| anyhow::anyhow!("channel required"))?;
            let id = db::resolve_channel(db, &channel)
                .await?
                .unwrap_or(channel);
            let limit = i("limit").unwrap_or(50).clamp(1, 1000);
            Ok(json!(db::channel_history(db, &id, limit, i("since")).await?))
        }

        "get_thread" => {
            let channel = s("channel").ok_or_else(|| anyhow::anyhow!("channel required"))?;
            let thread_ts = s("thread_ts").ok_or_else(|| anyhow::anyhow!("thread_ts required"))?;
            let id = db::resolve_channel(db, &channel).await?.unwrap_or(channel);
            Ok(json!(db::thread(db, &id, &thread_ts).await?))
        }

        "search_messages" => {
            let query = s("query").ok_or_else(|| anyhow::anyhow!("query required"))?;
            let channel_id = match s("channel") {
                Some(c) => db::resolve_channel(db, &c).await?,
                None => None,
            };
            let limit = i("limit").unwrap_or(50).clamp(1, 1000);
            Ok(json!(
                db::search(db, &query, channel_id.as_deref(), i("since"), limit).await?
            ))
        }

        "list_alerts" => Ok(json!(
            db::list_alerts(db, i("since"), b("unacknowledged_only")).await?
        )),

        "get_recent_activity" => Ok(json!(db::recent_activity(db, i("since")).await?)),

        other => Err(anyhow::anyhow!("unknown tool: {other}")),
    }
}
