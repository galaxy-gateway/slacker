# Slacker — Slack-scraping Chrome extension + Rust MCP server

## Context

Greenfield project (`/Users/caavere/Projects/slacker` is empty, not a git repo yet). Goal: a Chrome
extension installed on the Slack **web** app that scrapes channel history, threads, and reactions,
watches for alerts, and streams everything over a WebSocket to a local Rust server. The Rust server
persists the data and exposes it to AI agents as an **MCP server (stdio)** so agents can answer
"what happened in channel/thread X".

Confirmed design decisions (from user):
- **Capture:** DOM scraping (MutationObserver) — no Slack tokens, no private/official API.
- **MCP transport:** stdio (Claude Code / Claude Desktop style).
- **Persistence:** SQLite (history survives restarts, queryable, dedupe).
- **Alerts:** keyword/regex rules, @-mentions/DMs, watched-channel activity, reactions/thread replies.

### Key architecture constraint
A stdio MCP server is spawned by the agent client and lives only for that session; the extension's
WebSocket needs an always-on listener. One process can't be both. → **Two Rust binaries sharing one
SQLite file**: `slacker-daemon` (always-on WS + ingest + alerts) and `slacker-mcp` (per-session stdio
reader). SQLite (WAL mode) handles the concurrent reader/writer.

## Repository layout

```
slacker/
├── README.md
├── docs/
│   ├── architecture.md        # data flow, component contracts, lifecycle gotchas
│   ├── setup.md               # build daemon, load unpacked extension, register MCP
│   ├── ws-protocol.md         # extension <-> daemon JSON message schema
│   └── troubleshooting.md     # SW lifecycle, DOM-selector breakage, reconnects
├── extension/                 # Chrome MV3
│   ├── manifest.json
│   ├── src/
│   │   ├── content/
│   │   │   ├── selectors.js    # ALL Slack DOM selectors isolated here (fragile surface)
│   │   │   ├── scraper.js      # MutationObserver -> parse messages/reactions
│   │   │   └── thread-reader.js# scrape open thread pane replies
│   │   ├── background/
│   │   │   └── service-worker.js # single WS hub, reconnect, chrome.alarms keepalive
│   │   ├── popup/
│   │   │   ├── popup.html / popup.js / popup.css  # status + alert-rule config
│   │   └── shared/
│   │       └── protocol.js     # WS message-type constants (mirror of ws-protocol.md)
│   └── icons/ (16/48/128 png)
└── server/                     # single Rust crate, lib + 2 bins
    ├── Cargo.toml
    ├── migrations/0001_init.sql
    └── src/
        ├── lib.rs              # re-exports
        ├── db.rs               # sqlx pool, migrations, upsert/query helpers
        ├── models.rs           # Message, Thread, Reaction, AlertRule, Alert, Channel
        ├── protocol.rs         # serde structs for WS messages (extension contract)
        ├── alerts.rs           # rule evaluation engine
        └── bin/
            ├── daemon.rs       # tokio-tungstenite WS server :8765, ingest loop
            └── mcp.rs          # rmcp stdio server, read-only tools
```

## Component 1 — Chrome extension (MV3, DOM scrape)

- **manifest.json**: `manifest_version: 3`; `content_scripts` matched on `https://app.slack.com/*`
  (and `https://*.slack.com/*`); `background.service_worker`; `permissions`: `storage`,
  `notifications`, `alarms`; `host_permissions`: Slack hosts. WS to `ws://127.0.0.1:8765` is a
  loopback connect (allowed; no host permission needed for ws to localhost).
- **content/selectors.js**: every brittle Slack selector centralized (message list
  `[data-qa="message_container"]`, virtual-list rows, sender, ts, text blocks, reaction pills,
  thread pane). Isolating here means UI breakage = edit one file. Document this is the fragile part.
- **content/scraper.js**: `MutationObserver` on the message-list container. On added/changed nodes,
  parse into normalized message objects `{channel_id, channel_name, ts, user, text, thread_ts?,
  permalink?, reactions[]}`; dedupe by `ts` in-page before sending; `postMessage`/`runtime.sendMessage`
  to the service worker.
- **content/thread-reader.js**: when the thread pane is open, scrape replies and emit a `thread` msg.
- **background/service-worker.js**: owns the **single** WebSocket to the daemon. Reconnect w/
  exponential backoff; outbound queue while disconnected; `chrome.alarms` (~25s) keepalive ping to
  fight MV3 SW termination (documented gotcha). Receives `alert` push from daemon →
  `chrome.notifications.create`. Relays popup rule changes to daemon.
- **popup**: connection status, list/add/remove alert rules (keyword/regex/mention/channel/reaction),
  persisted via `chrome.storage` and pushed to daemon as `set_rules`.

### WS protocol (extension → daemon), JSON, see docs/ws-protocol.md
`hello{workspace,user}` · `message{...}` · `thread{channel_id,thread_ts,replies[]}` ·
`reaction{channel_id,ts,emoji,user,count}` · `set_rules{rules[]}` · `ping`
(daemon → extension): `ack` · `alert{rule_id,message,summary}` · `pong`

## Component 2 — Rust server (single crate, two bins, shared SQLite)

`Cargo.toml` deps: `tokio` (full), `tokio-tungstenite`, `rmcp` (official MCP SDK, stdio transport),
`sqlx` (sqlite, runtime-tokio, migrate), `serde`/`serde_json`, `regex`, `anyhow`, `tracing`,
`tracing-subscriber`.

- **db.rs**: open pool at `~/.local/share/slacker/slacker.db`, **WAL mode** (concurrent daemon writer
  + mcp reader), run `migrations/` on start. Helpers: `upsert_message`, `upsert_reaction`,
  `record_thread`, `query_history`, `get_thread`, `search`, `list_channels`, `list_alerts`, CRUD rules.
- **models.rs / protocol.rs**: serde structs; `protocol.rs` is the wire contract with the extension.
- **alerts.rs**: `evaluate(msg, &[AlertRule]) -> Vec<Alert>`. Rule kinds: `Keyword`/`Regex` (match text,
  compile regex once, cache), `Mention` (text/DM targets the user), `Channel` (ts in watched set),
  `Reaction` (reaction/thread-reply on tracked msg). Matches → insert `alerts`, return for push.
- **bin/daemon.rs**: bind `ws://127.0.0.1:8765`; per-connection task; on each inbound: upsert to DB,
  run `alerts::evaluate`, push `alert` back on match. Loads rules from DB, updates on `set_rules`.
- **bin/mcp.rs**: `rmcp` stdio server, **read-only** tools over the DB:
  - `list_channels()` · `get_channel_history(channel, limit?, since?)` ·
    `get_thread(channel, thread_ts)` · `search_messages(query, channel?, since?)` ·
    `list_alerts(since?, unacknowledged?)` · `get_recent_activity(since?)`
  Returns structured JSON; the agent composes the summary.

### SQLite schema (migrations/0001_init.sql)
`channels(id PK, name, workspace, last_seen)` ·
`messages(id PK, channel_id, ts, user, text, thread_ts, permalink, raw_json, ingested_at,
UNIQUE(channel_id, ts))` ·
`reactions(channel_id, ts, emoji, user, count, PRIMARY KEY(channel_id,ts,emoji,user))` ·
`alert_rules(id PK, kind, pattern, channel_filter, enabled)` ·
`alerts(id PK, rule_id, message_id, matched_at, acknowledged)`.
Threads are derived from `messages.thread_ts`; no separate table needed for v1.

## Out of scope for v1 (note in docs as future work)
- On-demand scrape relay (agent asks MCP → daemon → extension "go scrape thread X now"). v1 MCP only
  serves already-ingested data. Add a daemon control socket + extension command channel later.
- Multi-workspace disambiguation beyond a `workspace` field.

## Versioning / git (per user conventions)
Init git repo, first commit at **v0.1.0**. Suggested commit:
`feat: scaffold slacker chrome extension + rust mcp server (v0.1.0)`. Tag `v0.1.0`. (Recommend after
build; do not push without confirmation.)

## Verification (end-to-end)
1. **Build daemon**: `cd server && cargo build` → both `slacker-daemon` and `slacker-mcp` compile.
2. **Run daemon**: `cargo run --bin slacker-daemon` → logs "listening ws://127.0.0.1:8765", creates DB.
3. **Load extension**: Chrome → `chrome://extensions` → Developer mode → Load unpacked → `extension/`.
   Open `app.slack.com`, browse a channel/open a thread. Popup shows "connected".
4. **Verify ingest**: `sqlite3 ~/.local/share/slacker/slacker.db 'select count(*) from messages;'`
   grows as you scroll Slack; reactions/threads rows appear.
5. **Verify alerts**: add a keyword rule in popup; post/scroll a matching message → Chrome desktop
   notification fires; row in `alerts`.
6. **Verify MCP**: register `slacker-mcp` (`claude mcp add slacker -- <path>/slacker-mcp`) → in an
   agent call `get_channel_history` / `get_thread` / `list_alerts` and confirm scraped data returns.
7. Document any DOM-selector that broke during testing in `docs/troubleshooting.md`.
