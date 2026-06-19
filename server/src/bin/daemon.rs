//! slacker-daemon — always-on WebSocket server. Ingests scraped Slack data from the Chrome
//! extension, persists to SQLite, runs the alert engine, and pushes alerts back to the extension.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use base64::Engine as _;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use serde_json::{json, Value};

use slacker::alerts::{self, Event, EventKind};
use slacker::control;
use slacker::db::{self, Db};
use slacker::models::AlertRule;
use slacker::protocol::{
    AckData, AlertPush, ChannelStorage, Command, CommandResult, DataStatsResult, Inbound, Outbound,
    StatsResult, StoredResult, ThreadStateResult, PROTOCOL_VERSION,
};
use slacker::safety;

/// Rate-limit window for write policy (#22).
const RATE_WINDOW_SECS: i64 = 60;

/// How long a relayed command waits for the extension before giving up.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// Longer budget for writes that require the in-page confirm: a human has to click, which can
/// easily exceed the 15s DOM-op budget. Without this, a slow confirm trips a spurious timeout and
/// the audit log records `failed` even though the message later sends.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(180);

/// Budget for a file download (#35): fetch + base64 round-trip can take longer than a DOM op.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// Budget for a navigate (#9): may scroll the virtualized sidebar to find the channel.
const NAVIGATE_TIMEOUT: Duration = Duration::from_secs(45);

/// Budget for org-wide search (#48): typing + waiting for Slack's search results to render.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Cap on a single downloaded file (#35), override via SLACKER_MAX_DOWNLOAD_BYTES. Default 10 MiB —
/// the bytes ride the WS as base64, so keep it modest.
fn max_download_bytes() -> usize {
    std::env::var("SLACKER_MAX_DOWNLOAD_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10 * 1024 * 1024)
}

/// Current unix time in seconds. Matches the `ingested_at` epoch the DB stamps.
fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

struct State {
    db: Db,
    rules: RwLock<Vec<AlertRule>>,
    /// Outbound channel to the currently-connected extension (last writer wins). None when no
    /// extension is connected.
    ext_tx: Mutex<Option<mpsc::UnboundedSender<Outbound>>>,
    /// In-flight relayed commands awaiting a `command_result`, keyed by command id.
    pending: Mutex<HashMap<u64, oneshot::Sender<CommandResult>>>,
    next_id: AtomicU64,
    /// Muted channels and threads (#55) — checked on the hot ingest path, so cached in memory and
    /// kept in sync with the DB on every mute change. Thread key is (channel_id, root_ts).
    muted_channels: RwLock<HashSet<String>>,
    muted_threads: RwLock<HashSet<(String, String)>>,
    /// Shared auth token (#93). A WS connection must present it in `hello` before any frame is
    /// processed; the control socket validates it per request.
    token: String,
}

impl State {
    /// The extension's outbound sender, waiting briefly for it to (re)connect (#100). Chrome kills
    /// the MV3 service worker after ~30s idle and the keepalive alarm revives it within ~25s, so a
    /// command can land in the dead gap; without a grace period that race surfaces as an instant
    /// `no Slack tab connected` even though the socket is back seconds later.
    async fn ext_sender(&self) -> Result<mpsc::UnboundedSender<Outbound>> {
        const GRACE: Duration = Duration::from_secs(5);
        const POLL: Duration = Duration::from_millis(250);
        let deadline = tokio::time::Instant::now() + GRACE;
        loop {
            if let Some(tx) = self.ext_tx.lock().await.clone() {
                return Ok(tx);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(anyhow!("no Slack tab connected (open app.slack.com)"));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Relay an action to the connected extension and await its result (#9). Errors if no
    /// extension is connected or the command times out.
    async fn dispatch_command(
        &self,
        action: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.dispatch_command_timeout(action, args, COMMAND_TIMEOUT)
            .await
    }

    /// Relay an action with an explicit timeout. Writes that require an in-page confirm use a
    /// longer budget (a human has to click) so a slow confirm is not mis-recorded as a failure.
    async fn dispatch_command_timeout(
        &self,
        action: &str,
        args: serde_json::Value,
        budget: Duration,
    ) -> Result<serde_json::Value> {
        let tx = self.ext_sender().await?;
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (otx, orx) = oneshot::channel();
        self.pending.lock().await.insert(id, otx);

        tx.send(Outbound::Command(Command {
            id,
            action: action.to_string(),
            args,
        }))
        .map_err(|_| anyhow!("extension disconnected"))?;

        match timeout(budget, orx).await {
            Ok(Ok(res)) if res.ok => Ok(res.data.unwrap_or(serde_json::Value::Null)),
            Ok(Ok(res)) => Err(anyhow!(res
                .error
                .unwrap_or_else(|| "command failed".into()))),
            _ => {
                self.pending.lock().await.remove(&id);
                Err(anyhow!("command '{action}' timed out"))
            }
        }
    }

    /// Send a command to the extension without awaiting its result (fire-and-forget). Used for
    /// long or best-effort actions (immediate watch-scrape, channel sweep).
    async fn fire_command(&self, action: &str, args: serde_json::Value) {
        if let Some(tx) = self.ext_tx.lock().await.clone() {
            let id = self.next_id.fetch_add(1, Ordering::SeqCst);
            tx.send(Outbound::Command(Command {
                id,
                action: action.to_string(),
                args,
            }))
            .ok();
        }
    }

    /// Evaluate the write-as-user policy (#22/#90) for a proposed action. Does NOT record or send.
    async fn evaluate_write(
        &self,
        action: &str,
        channel: &str,
        text: &str,
    ) -> Result<safety::Decision> {
        let cfg = db::get_write_config(&self.db).await?;
        let recent = db::count_recent_writes(&self.db, RATE_WINDOW_SECS).await?;
        Ok(safety::evaluate(action, channel, text, &cfg, recent))
    }

    /// Headless re-scrape pass (#32): ask the extension to open + scrape every subscribed thread,
    /// so replies added while the pane was closed get captured. Best-effort — skips when no Slack
    /// tab is connected, and tolerates per-thread failures (a thread whose root is not currently
    /// rendered). Returned THREAD frames flow back through normal ingest and refresh the registry.
    async fn rescrape_subscribed(&self) {
        if self.ext_tx.lock().await.is_none() {
            return; // no extension connected; nothing to drive
        }
        let threads = match db::subscribed_threads(&self.db).await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "rescrape: subscribed_threads query failed");
                return;
            }
        };
        tracing::info!(
            count = threads.len(),
            "rescrape: sweeping subscribed threads"
        );
        for t in threads {
            let args = json!({ "channel_id": t.channel_id, "thread_ts": t.root_ts });
            if let Err(e) = self.dispatch_command("scrape_thread", args).await {
                tracing::debug!(thread = %t.root_ts, error = %e, "rescrape: thread skipped");
            }
            // Gentle cadence so we never hammer the live tab.
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// Download a file's bytes to disk (#35). The extension's service worker does the actual fetch
    /// (it has the Slack session + host permissions to read files.slack.com); the daemon decodes
    /// the base64, writes under SLACKER_FILES_DIR, and records the path. MCP supplies the resolved
    /// url/name from the files table.
    async fn download_file(&self, args: Value) -> Result<Value> {
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("download_file requires channel_id"))?;
        let ts = args
            .get("ts")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("download_file requires ts"))?;
        let url = args
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|u| !u.is_empty())
            .ok_or_else(|| anyhow!("download_file requires a file url"))?;
        let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("file");
        let max = max_download_bytes();

        // Relay to the extension SW, which fetches with the user's Slack auth and returns base64.
        let res = self
            .dispatch_command_timeout(
                "download_file",
                json!({ "url": url, "max_bytes": max }),
                DOWNLOAD_TIMEOUT,
            )
            .await?;
        let b64 = res
            .get("bytes_b64")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("extension returned no bytes"))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| anyhow!("bad base64 from extension: {e}"))?;

        // Write under {files_dir}/{channel}/{ts}_{safe name}.
        let safe = name.replace(['/', '\\'], "_").replace("..", "_");
        let dir = slacker::files_dir().join(channel);
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(format!("{ts}_{safe}"));
        tokio::fs::write(&path, &bytes).await?;
        let path_str = path.to_string_lossy().to_string();
        db::set_file_local_path(&self.db, channel, ts, name, url, &path_str).await?;
        Ok(json!({ "downloaded": true, "path": path_str, "size": bytes.len() }))
    }

    /// Kick off a channel-wide thread sweep (#32) without waiting for it. The sweep scrolls the
    /// whole channel and opens every thread — far longer than the relay timeout — so we fire the
    /// command and return; scraped THREAD frames flow back through normal ingest as they happen.
    async fn scrape_channel_threads(&self, args: Value) -> Result<Value> {
        let tx = self.ext_sender().await?;
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        tx.send(Outbound::Command(Command {
            id,
            action: "scrape_channel_threads".to_string(),
            args,
        }))
        .map_err(|_| anyhow!("extension disconnected"))?;
        Ok(json!({
            "started": true,
            "note": "sweeping the open channel's threads in the background; replies stream in as they are scraped"
        }))
    }

    /// Kick off a sweep of the aggregated Threads page without waiting for it. The extension
    /// navigates to the Threads view, scrolls the whole list, and expands each thread's older
    /// replies in place — far longer than the relay timeout, so fire-and-forget like
    /// scrape_channel_threads. Ingested frames carry source=threads_page and get auto-subscribed.
    async fn scrape_threads_page(&self, args: Value) -> Result<Value> {
        let tx = self.ext_sender().await?;
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        tx.send(Outbound::Command(Command {
            id,
            action: "scrape_threads_page".to_string(),
            args,
        }))
        .map_err(|_| anyhow!("extension disconnected"))?;
        Ok(json!({
            "started": true,
            "note": "sweeping the Threads page in the background; threads stream in via ingest and are auto-subscribed"
        }))
    }

    /// Hard purge (#56): delete a scope's rows and unlink its downloaded file blobs, or — with
    /// files_only — just remove the blobs and keep re-downloadable metadata. `dry_run` reports what
    /// would go without deleting. Local governance: no Slack contact, audited in `data_actions`.
    async fn forget(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("thread");
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("forget requires channel_id"))?;
        // id (thread root ts / message ts) is required except for channel scope.
        let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if scope != "channel" && id.is_empty() {
            return Err(anyhow!(
                "forget requires id (thread root ts or message ts) for this scope"
            ));
        }
        let files_only = args
            .get("files_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // Sum the on-disk bytes of in-scope downloaded files (for the report + to free them).
        let files = db::files_in_scope(&self.db, scope, channel, id).await?;
        let mut bytes_freed: u64 = 0;
        for f in &files {
            if !f.local_path.is_empty() {
                if let Ok(md) = tokio::fs::metadata(&f.local_path).await {
                    bytes_freed += md.len();
                }
            }
        }

        if dry_run {
            let counts = db::purge_counts(&self.db, scope, channel, id).await?;
            return Ok(json!({
                "dry_run": true, "scope": scope,
                "would_delete": if files_only { json!({ "files_blobs_only": true }) } else { json!(counts) },
                "bytes_freed": bytes_freed,
            }));
        }

        // Unlink the blobs (both modes free disk).
        let mut blobs_removed = 0;
        for f in &files {
            if !f.local_path.is_empty() && tokio::fs::remove_file(&f.local_path).await.is_ok() {
                blobs_removed += 1;
            }
        }

        if files_only {
            let kept = db::clear_local_paths_in_scope(&self.db, scope, channel, id).await?;
            db::record_data_action(
                &self.db,
                "purge_files",
                scope,
                Some(channel),
                Some(id),
                &format!("blobs={blobs_removed} bytes={bytes_freed}"),
                ident,
            )
            .await
            .ok();
            Ok(
                json!({ "purged_files": true, "blobs_removed": blobs_removed, "bytes_freed": bytes_freed, "metadata_kept": kept }),
            )
        } else {
            let deleted = db::purge_rows(&self.db, scope, channel, id).await?;
            // Tombstone-mute the scope so the live scraper does not immediately re-ingest what was
            // just deleted (exclude only hides reads — it does not stop ingest). Unmute to re-collect.
            match scope {
                "thread" => {
                    db::set_thread_muted(&self.db, channel, id, true).await.ok();
                    self.muted_threads
                        .write()
                        .await
                        .insert((channel.to_string(), id.to_string()));
                }
                "channel" => {
                    db::set_channel_muted(&self.db, channel, true).await.ok();
                    self.muted_channels
                        .write()
                        .await
                        .insert(channel.to_string());
                }
                _ => {}
            }
            db::record_data_action(
                &self.db,
                "forget",
                scope,
                Some(channel),
                Some(id),
                &format!(
                    "msgs={} files={} bytes={}",
                    deleted.messages, deleted.files, bytes_freed
                ),
                ident,
            )
            .await
            .ok();
            Ok(
                json!({ "forgotten": true, "muted": scope != "message", "deleted": deleted, "blobs_removed": blobs_removed, "bytes_freed": bytes_freed }),
            )
        }
    }

    /// Persist the retention policy (#59).
    async fn set_retention_config(&self, args: Value) -> Result<Value> {
        let cfg: slacker::models::RetentionConfig =
            serde_json::from_value(args).map_err(|e| anyhow!("bad retention config: {e}"))?;
        db::set_retention_config(&self.db, &cfg).await?;
        Ok(
            json!({ "ok": true, "max_age_days": cfg.max_age_days, "max_file_bytes": cfg.max_file_bytes }),
        )
    }

    /// One retention pass (#59): age-purge old messages, then LRU-evict downloaded file blobs over
    /// the byte cap (keeping metadata). No-op when both bounds are 0. Audited; logs what it dropped.
    async fn retention_sweep(&self, ident: &control::Identity) -> Value {
        let cfg = db::get_retention_config(&self.db).await.unwrap_or_default();
        let mut report = json!({ "ran": true });

        if cfg.max_age_days > 0 {
            let cutoff = now_epoch() - cfg.max_age_days * 86_400;
            if let Ok(counts) = db::purge_messages_older_than(&self.db, cutoff).await {
                if counts.messages > 0 || counts.files > 0 {
                    db::record_data_action(
                        &self.db,
                        "retention_age",
                        "global",
                        None,
                        None,
                        &format!(
                            "days={} msgs={} files={}",
                            cfg.max_age_days, counts.messages, counts.files
                        ),
                        ident,
                    )
                    .await
                    .ok();
                    tracing::info!(
                        days = cfg.max_age_days,
                        msgs = counts.messages,
                        files = counts.files,
                        "retention: age purge"
                    );
                }
                report["age_purged"] = json!(counts);
            }
        }

        if cfg.max_file_bytes > 0 {
            let files = db::downloaded_files_oldest_first(&self.db)
                .await
                .unwrap_or_default();
            let mut sized = Vec::new();
            let mut total: u64 = 0;
            for f in files {
                if let Ok(md) = tokio::fs::metadata(&f.local_path).await {
                    total += md.len();
                    sized.push((f, md.len()));
                }
            }
            let cap = cfg.max_file_bytes as u64;
            if total > cap {
                let (mut freed, mut evicted) = (0u64, 0i64);
                for (f, sz) in sized {
                    if total - freed <= cap {
                        break;
                    }
                    if tokio::fs::remove_file(&f.local_path).await.is_ok() {
                        db::set_file_local_path(
                            &self.db,
                            &f.channel_id,
                            &f.ts,
                            &f.name,
                            &f.url,
                            "",
                        )
                        .await
                        .ok();
                        freed += sz;
                        evicted += 1;
                    }
                }
                db::record_data_action(
                    &self.db,
                    "retention_files",
                    "global",
                    None,
                    None,
                    &format!("cap={cap} freed={freed} evicted={evicted}"),
                    ident,
                )
                .await
                .ok();
                tracing::info!(cap, freed, evicted, "retention: file-cap eviction");
                report["files_evicted"] = json!({ "evicted": evicted, "bytes_freed": freed });
            }
        }
        report
    }

    /// Subscribe / unsubscribe a thread (#31 work-list) from the UI or MCP — "watch this thread".
    /// Audited as a governance action; the re-scrape sweep then keeps it captured.
    async fn set_subscribed(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("set_subscribed requires channel_id"))?;
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("set_subscribed requires id (thread root ts)"))?;
        let subscribed = args
            .get("subscribed")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        db::set_thread_subscribed(&self.db, channel, id, subscribed).await?;
        db::refresh_thread(&self.db, channel, id).await.ok();
        db::record_data_action(
            &self.db,
            if subscribed {
                "subscribe"
            } else {
                "unsubscribe"
            },
            "thread",
            Some(channel),
            Some(id),
            "",
            ident,
        )
        .await
        .ok();
        // Capture-now: watching a thread immediately scrapes it (best-effort; the user is usually
        // viewing it, so the root is reachable). Background freshness is the rescrape sweep's job.
        if subscribed {
            self.fire_command(
                "scrape_thread",
                json!({ "channel_id": channel, "thread_ts": id }),
            )
            .await;
        }
        Ok(json!({ "ok": true, "subscribed": subscribed }))
    }

    /// Persist the background re-scrape policy (popup-driven). The timer re-reads it each cycle.
    async fn set_rescrape_config(&self, args: Value) -> Result<Value> {
        let cfg: slacker::models::RescrapeConfig =
            serde_json::from_value(args).map_err(|e| anyhow!("bad rescrape config: {e}"))?;
        db::set_rescrape_config(&self.db, &cfg).await?;
        Ok(json!({ "ok": true, "enabled": cfg.enabled, "interval_secs": cfg.interval_secs }))
    }

    async fn is_muted_channel(&self, channel: &str) -> bool {
        self.muted_channels.read().await.contains(channel)
    }

    async fn is_muted_thread(&self, channel: &str, root: &str) -> bool {
        self.muted_threads
            .read()
            .await
            .contains(&(channel.to_string(), root.to_string()))
    }

    /// Mute / unmute a thread or channel (#55). Persists, updates the in-memory ingest filter, and
    /// audits. Existing rows are kept — mute only stops *future* ingest.
    async fn set_mute(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("thread");
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("set_mute requires channel_id"))?;
        let muted = args.get("muted").and_then(|v| v.as_bool()).unwrap_or(true);
        match scope {
            "channel" => {
                db::set_channel_muted(&self.db, channel, muted).await?;
                let mut set = self.muted_channels.write().await;
                if muted {
                    set.insert(channel.to_string());
                } else {
                    set.remove(channel);
                }
            }
            "thread" => {
                let id = args.get("id").and_then(|v| v.as_str()).ok_or_else(|| {
                    anyhow!("set_mute requires id (thread root ts) for thread scope")
                })?;
                db::set_thread_muted(&self.db, channel, id, muted).await?;
                let mut set = self.muted_threads.write().await;
                let key = (channel.to_string(), id.to_string());
                if muted {
                    set.insert(key);
                } else {
                    set.remove(&key);
                }
            }
            _ => return Err(anyhow!("set_mute scope must be channel | thread")),
        }
        let target = args.get("id").and_then(|v| v.as_str());
        db::record_data_action(
            &self.db,
            if muted { "mute" } else { "unmute" },
            scope,
            Some(channel),
            target,
            "",
            ident,
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "scope": scope, "muted": muted }))
    }

    /// Soft-exclude / re-include a thread (#54). Local governance — never touches Slack, so it does
    /// not go through the write-gate; it is audited in `data_actions`. The daemon stays sole writer.
    async fn set_visibility(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("thread");
        if scope != "thread" {
            return Err(anyhow!(
                "set_visibility currently supports only thread scope (#54)"
            ));
        }
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("set_visibility requires channel_id"))?;
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("set_visibility requires id (thread root ts)"))?;
        let excluded = args
            .get("excluded")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        db::set_thread_excluded(&self.db, channel, id, excluded).await?;
        db::record_data_action(
            &self.db,
            if excluded { "exclude" } else { "include" },
            scope,
            Some(channel),
            Some(id),
            "",
            ident,
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "scope": scope, "id": id, "excluded": excluded }))
    }

    /// Add a goal (#82). Local-governance write, audited as scope=goal.
    async fn add_goal(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("add_goal requires title"))?;
        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let priority = args.get("priority").and_then(|v| v.as_i64()).unwrap_or(2);
        let id = db::insert_goal(&self.db, title, description, priority).await?;
        db::record_data_action(
            &self.db,
            "add_goal",
            "goal",
            None,
            Some(&id.to_string()),
            &format!("title={title}"),
            ident,
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "id": id }))
    }

    /// Update a goal (#82). Omitted fields are left unchanged. Local-governance write.
    async fn update_goal(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("update_goal requires id"))?;
        let title = args.get("title").and_then(|v| v.as_str()).map(String::from);
        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .map(String::from);
        let priority = args.get("priority").and_then(|v| v.as_i64());
        let enabled = args.get("enabled").and_then(|v| v.as_bool());
        let n = db::update_goal(&self.db, id, title, description, priority, enabled).await?;
        if n == 0 {
            return Err(anyhow!("no goal with id {id}"));
        }
        db::record_data_action(
            &self.db,
            "update_goal",
            "goal",
            None,
            Some(&id.to_string()),
            "",
            ident,
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "id": id }))
    }

    /// Hard-delete a goal (#82). Local-governance write.
    async fn delete_goal(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("delete_goal requires id"))?;
        let n = db::delete_goal(&self.db, id).await?;
        db::record_data_action(
            &self.db,
            "delete_goal",
            "goal",
            None,
            Some(&id.to_string()),
            "",
            ident,
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "deleted": n }))
    }

    /// Triage one message (#83). Validates status before any write, upserts, audits scope=message.
    async fn triage_message(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("triage_message requires channel_id"))?;
        let ts = args
            .get("ts")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("triage_message requires ts"))?;
        let status = args
            .get("status")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("triage_message requires status"))?
            .parse::<slacker::models::TriageStatus>()
            .map_err(|e| anyhow!(e))?;
        let goal_id = args.get("goal_id").and_then(|v| v.as_i64());
        let reason = args.get("reason").and_then(|v| v.as_str()).unwrap_or("");
        db::upsert_triage(
            &self.db,
            channel,
            ts,
            status.as_str(),
            goal_id,
            reason,
            ident.label(),
        )
        .await?;
        db::record_data_action(
            &self.db,
            "triage",
            "message",
            Some(channel),
            Some(ts),
            status.as_str(),
            ident,
        )
        .await
        .ok();
        // Every triage mutation leaves a decision-log row (#84) — the auditable judgement history.
        db::insert_decision(
            &self.db,
            channel,
            ts,
            goal_id,
            &format!("triaged_{}", status.as_str()),
            reason,
            ident.label(),
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "channel_id": channel, "ts": ts, "status": status.as_str() }))
    }

    /// Apply one triage decision to many messages (#83). Status validated once; capped at 200.
    async fn bulk_triage(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let status = args
            .get("status")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("bulk_triage requires status"))?
            .parse::<slacker::models::TriageStatus>()
            .map_err(|e| anyhow!(e))?;
        let goal_id = args.get("goal_id").and_then(|v| v.as_i64());
        let reason = args.get("reason").and_then(|v| v.as_str()).unwrap_or("");
        let items = args
            .get("items")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("bulk_triage requires items"))?;
        if items.len() > 200 {
            return Err(anyhow!(
                "bulk_triage caps at 200 items, got {}",
                items.len()
            ));
        }
        let mut n = 0u64;
        for it in items {
            let channel = it
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("each item needs channel_id"))?;
            let ts = it
                .get("ts")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("each item needs ts"))?;
            db::upsert_triage(
                &self.db,
                channel,
                ts,
                status.as_str(),
                goal_id,
                reason,
                ident.label(),
            )
            .await?;
            db::insert_decision(
                &self.db,
                channel,
                ts,
                goal_id,
                &format!("triaged_{}", status.as_str()),
                reason,
                ident.label(),
            )
            .await
            .ok();
            n += 1;
        }
        db::record_data_action(
            &self.db,
            "bulk_triage",
            "message",
            None,
            None,
            &format!("status={} n={n}", status.as_str()),
            ident,
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "count": n, "status": status.as_str() }))
    }

    /// Remove a message's triage decision (#83).
    async fn untriage_message(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("untriage_message requires channel_id"))?;
        let ts = args
            .get("ts")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("untriage_message requires ts"))?;
        let n = db::delete_triage(&self.db, channel, ts).await?;
        db::record_data_action(
            &self.db,
            "untriage",
            "message",
            Some(channel),
            Some(ts),
            "",
            ident,
        )
        .await
        .ok();
        db::insert_decision(&self.db, channel, ts, None, "untriaged", "", "")
            .await
            .ok();
        Ok(json!({ "ok": true, "deleted": n }))
    }

    /// Advance an agent's triage cursor (#87). Pure DB write (settings row), audited in
    /// data_actions. The agent advances it explicitly after draining the queue — never auto.
    async fn set_cursor(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        // Explicit arg wins; else the caller's agent name (#88); else the shared default label.
        // Never the session id — a cursor must survive across runs of the same agent.
        let agent =
            args.get("agent")
                .and_then(|v| v.as_str())
                .unwrap_or(if ident.agent.is_empty() {
                    "default"
                } else {
                    &ident.agent
                });
        let ingested_at = args
            .get("ingested_at")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("set_cursor requires ingested_at (epoch seconds)"))?;
        db::set_triage_cursor(&self.db, agent, ingested_at).await?;
        db::record_data_action(
            &self.db,
            "set_cursor",
            "cursor",
            None,
            Some(agent),
            &format!("ingested_at={ingested_at}"),
            ident,
        )
        .await
        .ok();
        Ok(json!({ "ok": true, "agent": agent, "ingested_at": ingested_at }))
    }

    /// Mark a thread seen (#33). MCP resolves the channel to an id and relays here via the control
    /// socket so the daemon stays the only writer.
    async fn mark_thread_seen(&self, args: Value) -> Result<Value> {
        let channel = args
            .get("channel_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("mark_thread_seen requires channel_id"))?;
        let root = args
            .get("thread_ts")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("mark_thread_seen requires thread_ts"))?;
        let seen = db::mark_thread_seen(&self.db, channel, root).await?;
        Ok(json!({ "marked": true, "last_seen_ts": seen }))
    }

    /// Preview-only (#22): run the gate, record the outcome, return the Decision. Sends nothing.
    async fn write_preflight(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let (action, channel, text) = write_args(&args)?;
        let decision = self.evaluate_write(&action, &channel, &text).await?;
        db::record_outbound(
            &self.db,
            &action,
            Some(&channel),
            Some(&text),
            decision.status,
            &decision.reason,
            ident,
        )
        .await?;
        Ok(json!({
            "allow": decision.allow,
            "dry_run": decision.dry_run,
            "status": decision.status,
            "reason": decision.reason,
            "mode": decision.mode,
            "decided_by": decision.decided_by,
        }))
    }

    /// Gate, then relay an actual write to the extension (#23/#24). The gate is authoritative here,
    /// so MCP cannot bypass it. Every outcome is recorded in the audit log.
    async fn execute_write(&self, mut args: Value, ident: &control::Identity) -> Result<Value> {
        let (action, channel, text) = write_args(&args)?;
        let decision = self.evaluate_write(&action, &channel, &text).await?;

        if !decision.allow {
            db::record_outbound(
                &self.db,
                &action,
                Some(&channel),
                Some(&text),
                "blocked",
                &decision.reason,
                ident,
            )
            .await?;
            return Ok(
                json!({ "sent": false, "blocked": true, "status": "blocked", "reason": decision.reason }),
            );
        }
        if decision.dry_run {
            db::record_outbound(
                &self.db,
                &action,
                Some(&channel),
                Some(&text),
                "dry_run",
                &decision.reason,
                ident,
            )
            .await?;
            return Ok(json!({
                "sent": false, "dry_run": true, "status": "dry_run", "reason": decision.reason,
                "would": { "action": action, "channel": channel, "text": text }
            }));
        }

        // Queue or live: use decision.mode resolved by the gate (#90 — no second config fetch).
        if decision.mode == "queue" {
            let id = db::record_queued(
                &self.db,
                &action,
                Some(&channel),
                Some(&text),
                &args.to_string(),
                ident,
            )
            .await?;
            return Ok(json!({
                "sent": false, "queued": true, "id": id, "status": "queued",
                "reason": "queued for human approval (write policy mode=queue)",
            }));
        }

        // Allowed and live: relay to the extension's content script. Tell it whether to skip the
        // in-page confirm (server-authoritative: mode=auto), and give a human-paced budget when
        // it won't.
        let skip_confirm = decision.mode == "auto";
        if let Value::Object(map) = &mut args {
            map.insert("skip_confirm".into(), Value::Bool(skip_confirm));
        }
        let budget = if skip_confirm {
            COMMAND_TIMEOUT
        } else {
            CONFIRM_TIMEOUT
        };
        match self
            .dispatch_command_timeout(&action, args.clone(), budget)
            .await
        {
            Ok(result) => {
                db::record_outbound(
                    &self.db,
                    &action,
                    Some(&channel),
                    Some(&text),
                    "sent",
                    "delivered to extension",
                    ident,
                )
                .await?;
                // Optional decision-log row (#84): when the caller passed a reason, record the
                // judgement alongside the outbound audit row. ts is the target message for a
                // reply/reaction, empty for a fresh send.
                if let Some(reason) = args
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .filter(|r| !r.is_empty())
                {
                    let cid = db::resolve_channel(&self.db, &channel)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| channel.clone());
                    let ts = args
                        .get("thread_ts")
                        .or_else(|| args.get("ts"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let act = if action == "add_reaction" {
                        "reacted"
                    } else {
                        "replied"
                    };
                    db::insert_decision(&self.db, &cid, ts, None, act, reason, ident.label())
                        .await
                        .ok();
                }
                Ok(json!({ "sent": true, "status": "sent", "result": result }))
            }
            Err(e) => {
                db::record_outbound(
                    &self.db,
                    &action,
                    Some(&channel),
                    Some(&text),
                    "failed",
                    &e.to_string(),
                    ident,
                )
                .await?;
                Ok(json!({ "sent": false, "status": "failed", "error": e.to_string() }))
            }
        }
    }

    /// Resolve a queued write (#89): approve → re-run the gate (config may have changed since
    /// queueing) and relay; reject → terminal `rejected`. HUMAN-ONLY — reachable solely from the
    /// popup's WS `resolve_queued` frame, never from a control-socket (MCP) action, so no agent
    /// can approve its own writes. The queued→* transition is guarded, so a resolve racing the
    /// TTL sweep (or a double-click) fires at most once.
    async fn resolve_queued(&self, id: i64, approve: bool, reason: &str) -> Result<Value> {
        let row = db::get_outbound(&self.db, id)
            .await?
            .ok_or_else(|| anyhow!("no queued write with id {id}"))?;
        if row.status != "queued" {
            return Err(anyhow!(
                "write {id} is '{}', not queued — already resolved or expired",
                row.status
            ));
        }
        if !approve {
            let why = if reason.is_empty() {
                "rejected by human"
            } else {
                reason
            };
            db::resolve_queued_status(&self.db, id, "rejected", why).await?;
            return Ok(json!({ "id": id, "status": "rejected" }));
        }

        // Re-gate with TODAY's policy: a channel pulled from the allowlist (or writes disabled)
        // after queueing must block here — approval is not a bypass.
        let channel = row.channel.clone().unwrap_or_default();
        let text = row.text.clone().unwrap_or_default();
        let decision = self.evaluate_write(&row.action, &channel, &text).await?;
        if !decision.allow || decision.dry_run {
            let why = format!("approval blocked by current policy: {}", decision.reason);
            db::resolve_queued_status(&self.db, id, "blocked", &why).await?;
            return Ok(json!({ "id": id, "status": "blocked", "reason": why }));
        }

        // Claim the row (queued → sent, optimistic) BEFORE relaying so a concurrent resolve or
        // sweep cannot double-send; a relay failure overwrites to failed below.
        let mut args: Value = serde_json::from_str(&row.args_json)
            .map_err(|_| anyhow!("queued write {id} has no executable args"))?;
        if !db::resolve_queued_status(&self.db, id, "sent", "approved — relaying").await? {
            return Err(anyhow!("write {id} was resolved concurrently"));
        }
        // The popup approval IS the human confirm — no second in-page dialog.
        if let Value::Object(map) = &mut args {
            map.insert("skip_confirm".into(), Value::Bool(true));
        }
        match self
            .dispatch_command_timeout(&row.action, args, COMMAND_TIMEOUT)
            .await
        {
            Ok(_) => {
                db::set_outbound_status(&self.db, id, "sent", "approved and delivered").await?;
                Ok(json!({ "id": id, "status": "sent" }))
            }
            Err(e) => {
                db::set_outbound_status(&self.db, id, "failed", &e.to_string()).await?;
                Ok(json!({ "id": id, "status": "failed", "error": e.to_string() }))
            }
        }
    }

    /// Withdraw one's own queued write (#89) — the only queue transition agents get. Ownership is
    /// checked against attribution (#88): same session id, or same non-empty agent name (a later
    /// run of the same named agent may cancel its predecessor's stale proposal).
    async fn cancel_queued(&self, args: Value, ident: &control::Identity) -> Result<Value> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("cancel_queued requires id"))?;
        let row = db::get_outbound(&self.db, id)
            .await?
            .ok_or_else(|| anyhow!("no queued write with id {id}"))?;
        if row.status != "queued" {
            return Err(anyhow!("write {id} is '{}', not queued", row.status));
        }
        let owns = (!ident.session_id.is_empty() && row.session_id == ident.session_id)
            || (!ident.agent.is_empty() && row.agent == ident.agent);
        if !owns {
            return Err(anyhow!(
                "write {id} belongs to agent '{}' — only its proposer may cancel it",
                row.agent
            ));
        }
        db::resolve_queued_status(&self.db, id, "canceled", "withdrawn by proposing agent").await?;
        db::record_data_action(
            &self.db,
            "cancel_queued",
            "outbound",
            row.channel.as_deref(),
            Some(&id.to_string()),
            "",
            ident,
        )
        .await
        .ok();
        Ok(json!({ "id": id, "status": "canceled" }))
    }

    /// The queue as the popup renders it (#89): pending writes plus the policy TTL.
    async fn queued_list_frame(&self) -> Outbound {
        let items = db::list_queued(&self.db).await.unwrap_or_default();
        let ttl = db::get_write_config(&self.db)
            .await
            .map(|c| c.queue_ttl_secs)
            .unwrap_or(86_400);
        Outbound::QueuedList(slacker::protocol::QueuedList {
            items: items
                .into_iter()
                .map(|r| slacker::protocol::QueuedWrite {
                    id: r.id,
                    action: r.action,
                    channel: r.channel.unwrap_or_default(),
                    text: r.text.unwrap_or_default(),
                    agent: r.agent,
                    created_at: r.created_at,
                })
                .collect(),
            ttl_secs: ttl,
        })
    }
}

/// Extract (action, channel, text-for-policy) from write args.
fn write_args(args: &Value) -> Result<(String, String, String)> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    if action.is_empty() {
        return Err(anyhow!("write requires an 'action'"));
    }
    let channel = args.get("channel").and_then(|v| v.as_str()).unwrap_or("");
    // Policy text: message body for sends; emoji for reactions; empty for mark_read.
    let text = args
        .get("text")
        .or_else(|| args.get("emoji"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Ok((action.to_string(), channel.to_string(), text.to_string()))
}

/// Intercept the `db` subcommand before the server boots: drop the operator into an interactive
/// `sqlite3` shell on the live DB. Read-only by default (the daemon is the sole writer; a stray
/// manual write can break alert/safety invariants) — pass `--write` to open read-write.
///
/// Honors `SLACKER_DB` via `slacker::db_path()`. Returns the sqlite3 exit code, or an error if the
/// `sqlite3` binary is missing. WAL lets this coexist with a running daemon.
fn run_db_shell(extra: &[String]) -> Result<i32> {
    let path = slacker::db_path();
    if !path.exists() {
        return Err(anyhow!(
            "no database at {} (start the daemon once to create it, or set SLACKER_DB)",
            path.display()
        ));
    }
    let mut write = false;
    let mut passthrough: Vec<String> = Vec::new();
    for a in extra {
        match a.as_str() {
            "--write" | "-w" => write = true,
            _ => passthrough.push(a.clone()),
        }
    }

    let mut cmd = std::process::Command::new("sqlite3");
    if !write {
        cmd.arg("-readonly");
    }
    cmd.arg(&path);
    cmd.args(&passthrough);

    eprintln!(
        "slacker db: {} ({})",
        path.display(),
        if write { "read-write" } else { "read-only" }
    );
    let status = cmd
        .status()
        .map_err(|e| anyhow!("failed to launch sqlite3 (is it installed and on PATH?): {e}"))?;
    Ok(status.code().unwrap_or(1))
}

#[tokio::main]
async fn main() -> Result<()> {
    // Subcommands are handled before any async/server setup. `db` opens a sqlite3 shell and exits.
    let argv: Vec<String> = std::env::args().collect();
    if argv.get(1).map(String::as_str) == Some("db") {
        let code = run_db_shell(&argv[2..])?;
        std::process::exit(code);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "slacker=info,slacker_daemon=info".into()),
        )
        .init();

    let path = slacker::db_path();
    tracing::info!(db = %path.display(), "opening database");
    let db = db::open(&path).await?;
    // Auth token (#93): mint on first run, then tighten the token + DB to 0600 (warns if either was
    // group/world readable). The token gates the WS and control socket below.
    let token = slacker::auth::load_or_create_token()?;
    slacker::auth::enforce_owner_only(&slacker::auth::token_path());
    slacker::auth::enforce_owner_only(&path);
    let rules = db::load_rules(&db).await.unwrap_or_default();
    let muted_channels: HashSet<String> = db::load_muted_channels(&db)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();
    let muted_threads: HashSet<(String, String)> = db::load_muted_threads(&db)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();
    let state = Arc::new(State {
        db,
        rules: RwLock::new(rules),
        ext_tx: Mutex::new(None),
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        muted_channels: RwLock::new(muted_channels),
        muted_threads: RwLock::new(muted_threads),
        token,
    });

    // Control socket (#10): let slacker-mcp trigger relayed commands.
    {
        let st = state.clone();
        let handler: control::Handler = Arc::new(move |action, args, ident| {
            let st = st.clone();
            let fut: BoxFuture<'static, Result<Value>> = Box::pin(async move {
                match action.as_str() {
                    // Safety gate (#22) — server-side, never touches the extension.
                    "write_preflight" => st.write_preflight(args, &ident).await,
                    // Gated write: gate -> relay -> audit (#23/#24).
                    "write" => st.execute_write(args, &ident).await,
                    // Thread seen-marker (#33) — a pure DB write, never touches the extension.
                    "mark_thread_seen" => st.mark_thread_seen(args).await,
                    // Soft exclude / include (#54) — local governance, pure DB write.
                    "set_visibility" => st.set_visibility(args, &ident).await,
                    // Watch / unwatch a thread (subscribe) from UI or MCP.
                    "set_subscribed" => st.set_subscribed(args, &ident).await,
                    // Background re-scrape policy for watched threads (popup-driven).
                    "set_rescrape" => st.set_rescrape_config(args).await,
                    "get_rescrape_config" => Ok(json!(db::get_rescrape_config(&st.db).await?)),
                    // Hard purge (#56) — delete rows + unlink blobs, or files-only. Local.
                    "forget" => st.forget(args, &ident).await,
                    // Mute / unmute (#55) — stop ingest for a thread/channel. Local.
                    "set_mute" => st.set_mute(args, &ident).await,
                    // Goal registry (#82) — local-governance writes, audited as scope=goal.
                    "add_goal" => st.add_goal(args, &ident).await,
                    "update_goal" => st.update_goal(args, &ident).await,
                    "delete_goal" => st.delete_goal(args, &ident).await,
                    // Per-message triage (#83) — local-governance writes, audited as scope=message.
                    "triage_message" => st.triage_message(args, &ident).await,
                    "bulk_triage" => st.bulk_triage(args, &ident).await,
                    "untriage_message" => st.untriage_message(args, &ident).await,
                    // Per-agent triage cursor (#87) — pure DB write, audited.
                    "set_cursor" => st.set_cursor(args, &ident).await,
                    // Withdraw own queued write (#89). Approval is NOT exposed here — popup only.
                    "cancel_queued" => st.cancel_queued(args, &ident).await,
                    // Retention policy (#59) — read / write / run the auto-cleanup. Local.
                    "get_retention_config" => Ok(json!(db::get_retention_config(&st.db).await?)),
                    "set_retention_config" => st.set_retention_config(args).await,
                    "run_retention" => Ok(st.retention_sweep(&ident).await),
                    // File download (#35): relay fetch to the extension, then write bytes to disk.
                    "download_file" => st.download_file(args).await,
                    // Channel-wide thread sweep (#32): fire-and-forget, results stream via ingest.
                    "scrape_channel_threads" => st.scrape_channel_threads(args).await,
                    // Threads-page sweep: fire-and-forget, frames auto-subscribe on ingest.
                    "scrape_threads_page" => st.scrape_threads_page(args).await,
                    // Navigate the live tab (#9): may scroll the sidebar to find the channel, so
                    // give it a longer budget than a plain DOM op.
                    "navigate" => {
                        st.dispatch_command_timeout("navigate", args, NAVIGATE_TIMEOUT)
                            .await
                    }
                    // Org-wide search (#48): drive Slack's search box + scrape results (longer budget).
                    "search_slack" => {
                        st.dispatch_command_timeout("search_slack", args, SEARCH_TIMEOUT)
                            .await
                    }
                    // Everything else relays straight to the extension (#9).
                    _ => st.dispatch_command(&action, args).await,
                }
            });
            fut
        });
        let sock = control::control_path();
        let ctrl_token = state.token.clone();
        tokio::spawn(async move {
            if let Err(e) = control::serve(sock, handler, ctrl_token).await {
                tracing::error!(error = %e, "control socket server stopped");
            }
        });
    }

    // Periodic re-scrape of watched threads (#32). Cadence comes from the popup-set RescrapeConfig
    // (durable in the DB), falling back to SLACKER_RESCRAPE_SECS. Off by default — opening a thread
    // marks it read in Slack. The loop re-reads config each cycle so popup changes take effect, and
    // idles (re-checking every 60s) while disabled.
    {
        let st = state.clone();
        let env_secs: i64 = std::env::var("SLACKER_RESCRAPE_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        tokio::spawn(async move {
            loop {
                let cfg = db::get_rescrape_config(&st.db).await.unwrap_or_default();
                let secs = if cfg.enabled {
                    cfg.interval_secs.max(60)
                } else {
                    env_secs
                };
                if secs <= 0 {
                    tokio::time::sleep(Duration::from_secs(60)).await; // disabled — re-check later
                    continue;
                }
                tokio::time::sleep(Duration::from_secs(secs as u64)).await;
                st.rescrape_subscribed().await;
            }
        });
    }

    // Queue TTL sweep (#89): expire writes that waited too long for approval. A stale reply is
    // worse than none. Cheap indexed UPDATE, so a tight 60s cadence is fine.
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.tick().await; // skip the immediate first tick
            loop {
                tick.tick().await;
                let ttl = db::get_write_config(&st.db)
                    .await
                    .map(|c| c.queue_ttl_secs)
                    .unwrap_or(86_400)
                    .max(60);
                match db::expire_queued(&st.db, ttl).await {
                    Ok(n) if n > 0 => tracing::info!(expired = n, "queued writes expired (TTL)"),
                    Err(e) => tracing::warn!(error = %e, "queue TTL sweep failed"),
                    _ => {}
                }
            }
        });
    }

    // Retention sweep (#59): periodic auto-cleanup. The sweep no-ops unless a policy is set, so the
    // timer is always on; cadence via SLACKER_RETENTION_SECS (default hourly).
    {
        let st = state.clone();
        let secs: u64 = std::env::var("SLACKER_RETENTION_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3600);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(secs.max(60)));
            tick.tick().await; // skip the immediate first tick
                               // Attribution (#88): the timer is the daemon acting on its own schedule.
            let ident = control::Identity {
                agent: "daemon".into(),
                session_id: String::new(),
            };
            loop {
                tick.tick().await;
                st.retention_sweep(&ident).await;
            }
        });
    }

    let addr = std::env::var("SLACKER_WS_ADDR").unwrap_or_else(|_| "127.0.0.1:8765".into());
    // The token model assumes loopback only (#93). Binding a routable interface exposes the port to
    // the network — warn loudly; auth still applies but this is outside the threat model.
    if !addr.starts_with("127.0.0.1")
        && !addr.starts_with("localhost")
        && !addr.starts_with("[::1]")
    {
        tracing::warn!(%addr, "WS bound to a non-loopback address — exposed beyond localhost; the token is the only guard");
    }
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
    let (mut write, mut rx) = ws.split();

    // Auth handshake (#93): the FIRST frame must be a `hello` carrying the valid token. Anything
    // else — wrong/missing token, or a non-hello frame (e.g. a fabricated `message`) — is closed
    // before it can touch the DB. Done before the writer task is spawned so we still own `write` to
    // send the close frame; a rejected client never gets registered as the extension.
    let close = |reason: &'static str| {
        WsMessage::Close(Some(CloseFrame {
            code: CloseCode::Library(4001),
            reason: reason.into(),
        }))
    };
    loop {
        match rx.next().await {
            Some(Ok(WsMessage::Text(t))) => match serde_json::from_str::<Inbound>(&t) {
                Ok(Inbound::Hello(h)) => {
                    if slacker::auth::token_eq(&h.token, &state.token) {
                        tracing::info!(workspace = %h.workspace, protocol = h.protocol_version, "extension authenticated");
                        break;
                    }
                    // Expected when no/stale token is configured; the client retries on a loop, so
                    // logging at WARN floods startup. Keep it at debug — an unauthed client is not a
                    // daemon fault.
                    tracing::debug!("ws auth failed: bad/missing token — closing");
                    let _ = write.send(close("auth: invalid token")).await;
                    return Ok(());
                }
                Ok(_) => {
                    tracing::debug!("ws auth failed: first frame was not a hello — closing");
                    let _ = write.send(close("auth: hello required")).await;
                    return Ok(());
                }
                Err(e) => {
                    tracing::debug!(error = %e, "bad frame before auth — ignoring");
                }
            },
            Some(Ok(WsMessage::Ping(_))) => {}
            Some(Ok(WsMessage::Close(_))) | None => return Ok(()),
            Some(Ok(_)) => {}
            Some(Err(e)) => return Err(e.into()),
        }
    }
    tracing::info!("extension connected");

    // A writer task drains an mpsc so the daemon can push frames (alerts, commands) to the
    // extension from anywhere, not just in reply to an inbound frame.
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Outbound>();
    let writer = tokio::spawn(async move {
        while let Some(out) = out_rx.recv().await {
            match serde_json::to_string(&out) {
                Ok(json) => {
                    // Frame tracing (RUST_LOG=slacker=debug): see every frame the daemon pushes
                    // to the extension. `trace` adds the full serialized JSON.
                    tracing::debug!(frame = ?out, "daemon -> ext");
                    tracing::trace!(json = %json, "daemon -> ext (raw)");
                    if write.send(WsMessage::Text(json)).await.is_err() {
                        break;
                    }
                }
                Err(e) => tracing::warn!(error = %e, "serialize outbound"),
            }
        }
    });
    *state.ext_tx.lock().await = Some(out_tx.clone());
    // Ack the authenticated hello so the extension clears any auth-failed state and learns our
    // protocol version (the handshake above consumed that hello).
    out_tx
        .send(Outbound::Ack(AckData {
            protocol_version: PROTOCOL_VERSION,
        }))
        .ok();

    while let Some(frame) = rx.next().await {
        let frame = frame?;
        let text = match frame {
            WsMessage::Text(t) => t,
            WsMessage::Ping(_) => continue, // tungstenite auto-pongs
            WsMessage::Close(_) => break,
            _ => continue,
        };

        // Frame tracing (RUST_LOG=slacker=trace): the raw inbound JSON, before parsing.
        tracing::trace!(json = %text, "ext -> daemon (raw)");

        let inbound: Inbound = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!(error = %e, "bad frame");
                continue;
            }
        };

        // Frame tracing (RUST_LOG=slacker=debug): every parsed frame the extension sends.
        tracing::debug!(frame = ?inbound, "ext -> daemon");

        for out in process(&state, inbound).await {
            out_tx.send(out).ok();
        }
    }

    *state.ext_tx.lock().await = None;
    writer.abort();
    Ok(())
}

/// Handle one inbound frame; returns frames to send back to the extension.
async fn process(state: &Arc<State>, inbound: Inbound) -> Vec<Outbound> {
    match inbound {
        Inbound::Ping => vec![Outbound::Pong],

        // Resolve a relayed command awaiting this result (#9).
        Inbound::CommandResult(res) => {
            if let Some(tx) = state.pending.lock().await.remove(&res.id) {
                tx.send(res).ok();
            }
            vec![]
        }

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

        Inbound::SetWriteConfig(cfg) => {
            if let Err(e) = db::set_write_config(&state.db, &cfg).await {
                tracing::warn!(error = %e, "set_write_config failed");
            }
            tracing::info!(
                enabled = cfg.enabled,
                dry_run = cfg.dry_run,
                "write policy updated"
            );
            vec![Outbound::Ack(AckData {
                protocol_version: PROTOCOL_VERSION,
            })]
        }

        // Governance action from the popup (#57) — same handlers MCP reaches via the control socket.
        // Attribution (#88): the popup is the human clicking, not an MCP session.
        Inbound::DataAction(d) => {
            let ident = control::Identity {
                agent: "popup".into(),
                session_id: String::new(),
            };
            let res = match d.action.as_str() {
                "set_mute" => state.set_mute(d.args, &ident).await,
                "set_visibility" => state.set_visibility(d.args, &ident).await,
                "set_subscribed" => state.set_subscribed(d.args, &ident).await,
                "set_rescrape" => state.set_rescrape_config(d.args).await,
                "forget" => state.forget(d.args, &ident).await,
                other => Err(anyhow!("unknown data_action: {other}")),
            };
            if let Err(e) = res {
                tracing::warn!(action = %d.action, error = %e, "data_action failed");
            }
            vec![]
        }

        // Backed-up indicator (#58): reply with the subset of these ts that are stored.
        Inbound::QueryStored(q) => match db::stored_ts(&state.db, &q.channel_id, &q.ts).await {
            Ok(stored) => vec![Outbound::StoredResult(StoredResult {
                channel_id: q.channel_id,
                stored,
            })],
            Err(e) => {
                tracing::debug!(error = %e, "query_stored failed");
                vec![]
            }
        },

        // Store metrics (#69): counts + the SQLite file size.
        Inbound::QueryStats => match db::stats(&state.db).await {
            Ok((
                messages,
                channels,
                threads,
                watched,
                files,
                files_downloaded,
                alerts,
                last_ingest_ts,
            )) => {
                let db_bytes = std::fs::metadata(slacker::db_path())
                    .map(|m| m.len())
                    .unwrap_or(0);
                vec![Outbound::Stats(StatsResult {
                    messages,
                    channels,
                    threads,
                    watched,
                    files,
                    files_downloaded,
                    alerts,
                    db_bytes,
                    last_ingest_ts,
                })]
            }
            Err(e) => {
                tracing::debug!(error = %e, "query_stats failed");
                vec![]
            }
        },

        // Per-channel storage breakdown for the Data management tab (#115).
        Inbound::QueryDataStats => match db::channel_storage_stats(&state.db).await {
            Ok(rows) => {
                let channels = rows
                    .into_iter()
                    .map(
                        |(channel_id, name, messages, threads, users, files, bytes)| {
                            ChannelStorage {
                                channel_id,
                                name,
                                messages,
                                threads,
                                users,
                                files,
                                bytes,
                            }
                        },
                    )
                    .collect();
                vec![Outbound::DataStats(DataStatsResult { channels })]
            }
            Err(e) => {
                tracing::debug!(error = %e, "query_data_stats failed");
                vec![]
            }
        },

        // Approval queue (#89): the popup asks for pending writes.
        Inbound::QueryQueued => vec![state.queued_list_frame().await],

        // Approval queue (#89): a human approved/rejected one queued write from the popup.
        // MUST be spawned, not awaited inline: an approve relays a `command` and awaits its
        // `command_result` on THIS socket — and this read loop is what delivers it, so awaiting
        // here deadlocks until the relay times out. The task pushes the refreshed queue when the
        // resolution finishes, so the popup still re-renders from daemon truth.
        Inbound::ResolveQueued(r) => {
            let st = state.clone();
            tokio::spawn(async move {
                if let Err(e) = st.resolve_queued(r.id, r.approve, &r.reason).await {
                    tracing::warn!(id = r.id, error = %e, "resolve_queued failed");
                }
                let frame = st.queued_list_frame().await;
                if let Some(tx) = st.ext_tx.lock().await.clone() {
                    tx.send(frame).ok();
                }
            });
            vec![]
        }

        // Inline-button state (#65): reply with the thread's governance flags.
        Inbound::QueryThreadState(q) => {
            match db::thread_flags(&state.db, &q.channel_id, &q.thread_ts).await {
                Ok((muted, excluded, subscribed)) => {
                    vec![Outbound::ThreadState(ThreadStateResult {
                        channel_id: q.channel_id,
                        thread_ts: q.thread_ts,
                        muted,
                        excluded,
                        subscribed,
                    })]
                }
                Err(e) => {
                    tracing::debug!(error = %e, "query_thread_state failed");
                    vec![]
                }
            }
        }

        Inbound::Message(m) => {
            // Mute (#55): drop a muted channel's messages, or a muted thread's replies, before storing.
            if state.is_muted_channel(&m.channel_id).await {
                return vec![];
            }
            if let Some(root) = m.thread_ts.as_deref() {
                if state.is_muted_thread(&m.channel_id, root).await {
                    return vec![];
                }
            }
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
            for f in &m.files {
                db::upsert_file(
                    &state.db,
                    &m.channel_id,
                    &m.ts,
                    &f.name,
                    &f.url,
                    &f.mimetype,
                    &f.thumb_url,
                    f.is_snippet,
                )
                .await
                .ok();
            }
            // A channel message that is itself a thread reply updates that thread's registry row (#30).
            if let Some(root) = m.thread_ts.as_deref() {
                db::refresh_thread(&state.db, &m.channel_id, root)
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
            let pushes = fire_alerts(state, &event).await;
            if !pushes.is_empty() {
                auto_follow(
                    state,
                    &m.channel_id,
                    thread_root(m.thread_ts.as_deref(), &m.ts),
                )
                .await;
            }
            pushes
        }

        Inbound::Thread(t) => {
            // Mute (#55): skip the whole frame for a muted channel or muted thread.
            if state.is_muted_channel(&t.channel_id).await
                || state.is_muted_thread(&t.channel_id, &t.thread_ts).await
            {
                return vec![];
            }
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
                for f in &reply.files {
                    db::upsert_file(
                        &state.db,
                        &t.channel_id,
                        &reply.ts,
                        &f.name,
                        &f.url,
                        &f.mimetype,
                        &f.thumb_url,
                        f.is_snippet,
                    )
                    .await
                    .ok();
                }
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
            // Promote this thread to a first-class registry row, recomputed from messages (#30).
            db::refresh_thread(&state.db, &t.channel_id, &t.thread_ts)
                .await
                .ok();
            // The aggregated Threads page only shows threads the user follows — mirror that as
            // subscribed so the background re-scrape keeps them fresh.
            if t.source.as_deref() == Some("threads_page") {
                db::set_thread_subscribed(&state.db, &t.channel_id, &t.thread_ts, true)
                    .await
                    .ok();
            }
            // Auto-follow if any reply tripped an alert (#31).
            if !pushes.is_empty() {
                auto_follow(state, &t.channel_id, &t.thread_ts).await;
            }
            pushes
        }

        Inbound::Reaction(r) => {
            if state.is_muted_channel(&r.channel_id).await {
                return vec![];
            }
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
            let pushes = fire_alerts(state, &event).await;
            if !pushes.is_empty() {
                auto_follow(state, &r.channel_id, &r.ts).await;
            }
            pushes
        }
    }
}

/// Root id of the thread an event belongs to: the thread root for a reply, else the message itself
/// (a top-level message is the root of any thread that later forms under it).
fn thread_root<'a>(thread_ts: Option<&'a str>, ts: &'a str) -> &'a str {
    thread_ts.unwrap_or(ts)
}

/// Auto-follow (#31): subscribe a thread and ensure it has a registry row. Called when an alert
/// fires so the thread becomes part of the re-scrape work-list (#32).
async fn auto_follow(state: &Arc<State>, channel_id: &str, root_ts: &str) {
    db::set_thread_subscribed(&state.db, channel_id, root_ts, true)
        .await
        .ok();
    db::refresh_thread(&state.db, channel_id, root_ts)
        .await
        .ok();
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

#[cfg(test)]
mod tests {
    use super::thread_root;

    #[test]
    fn root_is_thread_ts_for_replies_else_self() {
        // A reply carries the root in thread_ts.
        assert_eq!(thread_root(Some("100.1"), "100.9"), "100.1");
        // A top-level message is its own thread root.
        assert_eq!(thread_root(None, "100.9"), "100.9");
    }
}
