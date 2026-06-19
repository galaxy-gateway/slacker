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

**Prerequisites:** Rust stable toolchain (`cargo`), Google Chrome/Chromium with Developer mode, and
an MCP-capable agent client (Claude Code, Claude Desktop).

A self-documenting `Makefile` drives the project — run `make` to list targets:

```bash
git clone https://github.com/galaxy-gateway/slacker.git && cd slacker
make smoke          # sanity-check the server end-to-end (no Chrome needed)
make release        # build the server (optimized)
make install        # copy binaries onto PATH (PREFIX=~/.local/bin)
make serve          # run the daemon (keep it running)
make smoke          # end-to-end ingest + alert + MCP test
make mcp-register   # register MCP with Claude Code and/or opencode
make db-stats       # row counts in the SQLite DB
```

Then load the extension: `chrome://extensions` → Developer mode → Load unpacked → `extension/`.

Full walkthrough in [`docs/setup.md`](docs/setup.md).

Open `app.slack.com`, browse channels/threads, and the daemon fills the DB. Add alert rules in the
extension popup. Ask your agent to call any of the read-only MCP tools: `list_channels`,
`get_channel_history`, `get_thread`, `search_messages` (FTS5), `list_threads`,
`get_channel_summary`, `get_user_activity`, `get_mentions`, `get_reactions`, `list_alerts`,
`get_recent_activity`. All return `{items, count, next_cursor}`; paginate with `cursor`.

## Docs

- [`docs/architecture.md`](docs/architecture.md) — data flow, lifecycle gotchas
- [`docs/setup.md`](docs/setup.md) — build, install, register
- [`docs/ws-protocol.md`](docs/ws-protocol.md) — extension ↔ daemon message schema
- [`docs/querying.md`](docs/querying.md) — query the SQLite DB directly with the `sqlite3` CLI
- [`docs/troubleshooting.md`](docs/troubleshooting.md) — common issues (DOM breakage, SW death)
- [`docs/plan.md`](docs/plan.md) — original design plan
- [`docs/roadmap.md`](docs/roadmap.md) — proposed feature enhancements (phased)

## Caveats

- **DOM scraping is fragile.** Slack UI changes break selectors — all isolated in
  `extension/src/content/selectors.js`. See troubleshooting.
- Scrapes only what you actually view in the browser; it is not a backfill of full history.
- Personal/local tool. Respect your workspace's policies on automated access.
