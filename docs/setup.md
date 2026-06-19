# Setup

## Prerequisites

- Rust toolchain (`cargo`) — stable.
- Google Chrome (or Chromium) with Developer mode.
- An MCP-capable agent client (Claude Code, Claude Desktop, etc.).

> The `Makefile` wraps every step. Run `make` to list targets. Commands below show the `make`
> target first, with the raw equivalent underneath.

## 0. (optional) Verify the server half before touching Chrome

```bash
make smoke   # fake Slack frames -> ingest -> alerts -> MCP read; prints PASS
```

## 1. Build the server

```bash
make release
# raw: cd server && cargo build --release
# produces server/target/release/slacker-daemon and slacker-mcp
```

## 2. Run the daemon (keep running)

```bash
make serve
# raw: ./server/target/release/slacker-daemon
# logs: listening ws://127.0.0.1:8765  + opens ~/.local/share/slacker/slacker.db
```

Environment overrides:

| Var | Default | Meaning |
|-----|---------|---------|
| `SLACKER_DB` | `~/.local/share/slacker/slacker.db` | SQLite path |
| `SLACKER_WS_ADDR` | `127.0.0.1:8765` | WS bind address |
| `SLACKER_CONTROL` | `<db dir>/control.sock` | daemon↔MCP control socket path |
| `RUST_LOG` | `slacker=info` | log filter |

**Frame tracing.** To watch every WebSocket frame crossing the daemon, run with
`RUST_LOG=slacker=debug` (or use `make run-debug` / `make serve-debug`, which set it for you).
`debug` logs each parsed frame in both directions (`ext -> daemon` / `daemon -> ext`);
`slacker=trace` additionally logs the raw JSON of every frame before/after (de)serialization.

Run it under launchd/systemd/`tmux` so it stays up. (If you change `SLACKER_WS_ADDR`, also update
`WS_URL` in `extension/src/shared/protocol.js`.)

**Run at login (macOS).** `make install-service` installs the binaries (via `make install`),
writes a launchd agent to `~/Library/LaunchAgents/com.slacker.daemon.plist`, and loads it so the
daemon starts at login and restarts on crash (`RunAtLoad` + `KeepAlive`). The plist bakes in the
current `DB`, `WS_ADDR`, and `RUST_LOG` make values; override on the CLI to change them
(e.g. `make install-service DB=/path/to.db`). Logs go to
`~/Library/Logs/slacker-daemon.{out,err}.log`. Remove with `make uninstall-service`. Re-run
`make install-service` after upgrading to point the agent at the new binary and reload it.
Check the agent and daemon at any time with `make service-status` (plist presence, loaded/running
state + PID, and whether the WS port is listening).

## 3. Load the extension

1. `chrome://extensions`
2. Enable **Developer mode** (top right)
3. **Load unpacked** → select the `extension/` directory
4. Open `https://app.slack.com`. Click the Slacker toolbar icon → popup should show **connected**.

## 3a. Paste the auth token (#93)

The daemon refuses unauthenticated connections. On its first run it mints a token at
`~/.local/share/slacker/token` (mode 0600). Print it and paste it into the extension once:

```
make token
```

In the popup **Status** tab, paste it into **Daemon token** and click **Save token**. Until a valid
token is set the popup shows an auth warning and the status stays disconnected. (`SLACKER_TOKEN`
overrides the file on the daemon side if you prefer to manage it yourself.)

## 3b. Backfill a channel's history

Scraping only captures messages that render as you browse. To pull a channel's older history into
the DB, open the channel and click **Backfill this channel** in the popup. It auto-scrolls the
message list upward, letting the scraper ingest each lazy-loaded batch, until it reaches the channel
start (or a safety cap of ~800 scroll batches — rerun to continue a very long channel). **Stop**
halts it. Progress (batches + oldest timestamp reached) shows in the popup. Leave the Slack tab
focused while it runs.

## 4. Add alert rules

In the popup, choose a kind (keyword / regex / mention / channel / reaction), enter a pattern, and
**add**. Rules persist in `chrome.storage` and are pushed to the daemon. A matching event fires a
desktop notification and is recorded in the `alerts` table.

## 5. Register the MCP server with your agent

`make mcp-register` registers slacker with whichever supported clients are present —
**Claude Code** and/or **opencode** — and skips any that are missing. It prefers a `slacker-mcp`
already on your `PATH` (run `make install` first), and otherwise falls back to the release build.

```bash
make install          # optional: put slacker-mcp on PATH (PREFIX=~/.local/bin)
make mcp-register             # global user config (default)
make mcp-register SCOPE=project   # register for the current project only
SLACKER_AGENT_NAME=interactive make mcp-register   # tag actions for audit (#88)
```

Scope mapping:

| `SCOPE`   | Claude Code            | opencode                                   |
|-----------|------------------------|--------------------------------------------|
| `user`    | `claude mcp add -s user` | `~/.config/opencode/opencode.json`       |
| `project` | `claude mcp add -s project` (shared `.mcp.json`) | `./opencode.json`        |

Re-running is idempotent (the prior entry is replaced). Remove the registration with
`make mcp-unregister` (same `SCOPE`) — this is safe and reversible: it only edits the client's MCP
config, leaving the DB, daemon, service, and binaries untouched. To register by hand instead:

```bash
# Claude Code (stdio)
claude mcp add slacker -- /absolute/path/to/slacker-mcp
```

Or add to any client's MCP config (stdio transport):

```json
{
  "mcpServers": {
    "slacker": { "command": "/absolute/path/to/slacker-mcp" }
  }
}
```

Then in the agent (all read-only, results are `{items, count, next_cursor}`):
`list_channels`, `get_channel_history`, `get_thread`, `search_messages` (FTS5),
`list_threads`, `get_channel_summary`, `get_user_activity`, `get_mentions`, `get_reactions`,
`list_alerts`, `get_recent_activity`, `get_extension_status`, `get_write_config`,
`list_outbound_actions`, `preview_write`. Paginated tools accept `limit` + `cursor` (pass the prior
response's `next_cursor`) and `before`/`after`/`since` bounds.

**Write tools (#23/#24):** `send_message`, `reply_in_thread`, `add_reaction`, `mark_read`. They post
**as you** via the live Slack tab and are **off by default** — every call passes the server-side
write policy (default-deny, dry-run, broadcast block, channel allowlist, rate limit) AND an in-page
confirmation before the DOM is touched. Every attempt is logged to `outbound_actions`. Enable + tune
in the popup's **Write policy** section; start with dry-run on. `preview_write` runs the gate without
sending. Reaching Slack's DOM is the fragile part (selectors in `content/actions.js` /
`selectors.js`) — verify on the live app.

**Recommended ramp (#90):** start with dry-run enabled to observe what agents would send → flip
dry-run off with global mode `queue` so all writes need human approval → once comfortable, set
`add_reaction` (and optionally `mark_read`) to `auto` in the Per-tool policy table (low-risk ops
with no visible message content) → leave `reply_in_thread` on `queue` until the agent's threading
behavior is well-understood → keep `send_message` on `queue` with a per-tool channel allowlist
(e.g. `#bot-sandbox`) until you trust the agent's judgment in production channels.

## Verify end-to-end

```bash
make db-stats   # row counts; messages climb as you browse Slack
# raw: sqlite3 ~/.local/share/slacker/slacker.db 'select count(*) from messages;'
```

To explore the data by hand (schema + ready-to-run queries), see
[`querying.md`](querying.md).
