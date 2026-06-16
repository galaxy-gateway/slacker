//! Local control socket (#10): a Unix-domain socket the always-on daemon listens on so the
//! per-session `slacker-mcp` process can trigger live/relayed actions (the daemon owns the
//! extension WebSocket). Reads stay direct-to-SQLite; only live/write ops use this path.
//!
//! Wire format: newline-delimited JSON. Request `{ "action": "...", "args": {...} }`,
//! response `{ "ok": bool, "data"?: any, "error"?: string }`. A connection may carry many
//! request/response pairs.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

/// Who is asking (#88): the per-session id `slacker-mcp` generates at startup plus the optional
/// friendly agent name from `SLACKER_AGENT_NAME`. Travels as top-level fields on every control
/// request; the daemon stamps it into audit rows (`outbound_actions`, `data_actions`,
/// `decided_by`). Both empty for pre-attribution callers — never trusted for authz, audit only.
#[derive(Debug, Clone, Default)]
pub struct Identity {
    pub agent: String,
    pub session_id: String,
}

impl Identity {
    /// The attribution label audit rows carry: the friendly agent name when set, else the session
    /// id (a session id is still distinguishable, just not stable across runs).
    pub fn label(&self) -> &str {
        if self.agent.is_empty() {
            &self.session_id
        } else {
            &self.agent
        }
    }
}

/// This process's identity as a control-socket client (#88). The session id is stable for the
/// process lifetime (`mcp-<pid>-<epoch>`); the agent name comes from `SLACKER_AGENT_NAME`.
pub fn client_identity() -> Identity {
    static SESSION_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let session_id = SESSION_ID.get_or_init(|| {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("mcp-{}-{}", std::process::id(), epoch)
    });
    Identity {
        agent: std::env::var("SLACKER_AGENT_NAME").unwrap_or_default(),
        session_id: session_id.clone(),
    }
}

/// Async handler the daemon supplies: `(action, args, identity) -> data`. Kept generic so this
/// module does not depend on the daemon binary's `State` type.
pub type Handler =
    Arc<dyn Fn(String, Value, Identity) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

/// Default control-socket path: alongside the DB. Override with `SLACKER_CONTROL`.
pub fn control_path() -> PathBuf {
    if let Ok(p) = std::env::var("SLACKER_CONTROL") {
        return PathBuf::from(p);
    }
    crate::db_path()
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("control.sock")
}

/// Run the control-socket server until the process exits. Removes any stale socket file first and
/// tightens it to 0600 so only the owner can issue commands (#93); `token` is required on every
/// request (defense in depth on top of the Unix-socket file mode).
pub async fn serve(path: PathBuf, handler: Handler, token: String) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let _ = std::fs::remove_file(&path); // clear a stale socket from a previous run
    let listener = UnixListener::bind(&path)?;
    crate::auth::set_mode_600(&path); // chmod after bind — owner-only
    tracing::info!(socket = %path.display(), "control socket listening");

    let token = Arc::new(token);
    loop {
        let (stream, _) = listener.accept().await?;
        let handler = handler.clone();
        let token = token.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_conn(stream, handler, token).await {
                tracing::debug!(error = %e, "control connection ended");
            }
        });
    }
}

async fn handle_conn(stream: UnixStream, handler: Handler, token: Arc<String>) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        let action = req.get("action").and_then(|a| a.as_str()).unwrap_or("");
        let args = req.get("args").cloned().unwrap_or(json!({}));
        let str_at = |k: &str| {
            req.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        // Reject any request that does not carry the matching token (#93).
        if !crate::auth::token_eq(&str_at("token"), &token) {
            let mut s = serde_json::to_string(
                &json!({ "ok": false, "error": "auth: invalid control token" }),
            )?;
            s.push('\n');
            write.write_all(s.as_bytes()).await?;
            write.flush().await?;
            continue;
        }
        let ident = Identity {
            agent: str_at("agent"),
            session_id: str_at("session_id"),
        };

        let resp = match handler(action.to_string(), args, ident).await {
            Ok(data) => json!({ "ok": true, "data": data }),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        };
        let mut s = serde_json::to_string(&resp)?;
        s.push('\n');
        write.write_all(s.as_bytes()).await?;
        write.flush().await?;
    }
    Ok(())
}

/// Client: connect to the daemon's control socket, issue one action, return its `data`.
/// Used by `slacker-mcp` for live/relayed tools.
pub async fn call(action: &str, args: Value) -> Result<Value> {
    let path = control_path();
    let stream = UnixStream::connect(&path).await.map_err(|e| {
        anyhow!(
            "daemon control socket unavailable ({}): {e}",
            path.display()
        )
    })?;
    let (read, mut write) = stream.into_split();

    let ident = client_identity();
    let token = crate::auth::read_token()?;
    let mut req = serde_json::to_string(&json!({
        "action": action,
        "args": args,
        "agent": ident.agent,
        "session_id": ident.session_id,
        "token": token,
    }))?;
    req.push('\n');
    write.write_all(req.as_bytes()).await?;
    write.flush().await?;

    let mut line = String::new();
    BufReader::new(read).read_line(&mut line).await?;
    let resp: Value = serde_json::from_str(line.trim())?;
    if resp.get("ok").and_then(|o| o.as_bool()) == Some(true) {
        Ok(resp.get("data").cloned().unwrap_or(Value::Null))
    } else {
        Err(anyhow!(resp
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown control error")
            .to_string()))
    }
}
