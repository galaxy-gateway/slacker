# Slacker

Chrome extension + local Rust server that turns the Slack **web** app into a queryable feed for
AI agents. The extension scrapes channel history, threads, and reactions from the page DOM and
streams them over a WebSocket to an always-on Rust daemon, which persists everything to SQLite and
runs an alert engine. A second Rust binary is a **stdio MCP server** that lets your agents ask
"what happened in channel/thread X" and "what alerts fired".

```
 Slack web (DOM)
      │  MutationObserver scrape
      ▼
 Chrome extension ──ws://127.0.0.1:8765──▶ slacker-daemon ──┐
   content + service worker                 (WS + alerts)   │ SQLite
                                                            ▼  ~/.local/share/slacker/slacker.db
 your agent  ◀──stdio MCP──  slacker-mcp  ◀─────────────────┘
```

## Components

| Part | Path | Role |
|------|------|------|
| Chrome extension (MV3) | `extension/` | DOM scrape, WebSocket client, alert-rule UI |
| `slacker-daemon` | `server/src/bin/daemon.rs` | Always-on WS server, ingest, alert engine, DB writer |
| `slacker-mcp` | `server/src/bin/mcp.rs` | Per-session stdio MCP server, DB reader |
| Shared lib | `server/src/{db,models,protocol,alerts}.rs` | DB, models, wire contract, rules |

Two binaries because a stdio MCP server lives only for one agent session, but the extension's
socket must stay up — they share one SQLite file (WAL mode).

## Quick start

See [`docs/setup.md`](docs/setup.md). Short version:

```bash
# 1. build
cd server && cargo build --release

# 2. run the daemon (keep it running)
./target/release/slacker-daemon

# 3. load the extension: chrome://extensions → Developer mode → Load unpacked → extension/

# 4. register the MCP server with your agent
claude mcp add slacker -- /absolute/path/server/target/release/slacker-mcp
```

Open `app.slack.com`, browse channels/threads, and the daemon fills the DB. Add alert rules in the
extension popup. Ask your agent to call `list_channels`, `get_channel_history`, `get_thread`,
`search_messages`, `list_alerts`, or `get_recent_activity`.

## Docs

- [`docs/architecture.md`](docs/architecture.md) — data flow, lifecycle gotchas
- [`docs/setup.md`](docs/setup.md) — build, install, register
- [`docs/ws-protocol.md`](docs/ws-protocol.md) — extension ↔ daemon message schema
- [`docs/troubleshooting.md`](docs/troubleshooting.md) — common issues (DOM breakage, SW death)
- [`docs/plan.md`](docs/plan.md) — original design plan

## Caveats

- **DOM scraping is fragile.** Slack UI changes break selectors — all isolated in
  `extension/src/content/selectors.js`. See troubleshooting.
- Scrapes only what you actually view in the browser; it is not a backfill of full history.
- Personal/local tool. Respect your workspace's policies on automated access.
