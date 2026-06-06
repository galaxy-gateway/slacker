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
| `RUST_LOG` | `slacker=info` | log filter |

Run it under launchd/systemd/`tmux` so it stays up. (If you change `SLACKER_WS_ADDR`, also update
`WS_URL` in `extension/src/shared/protocol.js`.)

## 3. Load the extension

1. `chrome://extensions`
2. Enable **Developer mode** (top right)
3. **Load unpacked** → select the `extension/` directory
4. Open `https://app.slack.com`. Click the Slacker toolbar icon → popup should show **connected**.

## 4. Add alert rules

In the popup, choose a kind (keyword / regex / mention / channel / reaction), enter a pattern, and
**add**. Rules persist in `chrome.storage` and are pushed to the daemon. A matching event fires a
desktop notification and is recorded in the `alerts` table.

## 5. Register the MCP server with your agent

Claude Code:

```bash
make mcp-register
# raw: claude mcp add slacker -- /absolute/path/to/server/target/release/slacker-mcp
```

Or add to your client's MCP config (stdio transport):

```json
{
  "mcpServers": {
    "slacker": { "command": "/absolute/path/to/server/target/release/slacker-mcp" }
  }
}
```

Then in the agent (all read-only, results are `{items, count, next_cursor}`):
`list_channels`, `get_channel_history`, `get_thread`, `search_messages` (FTS5),
`list_threads`, `get_channel_summary`, `get_user_activity`, `get_mentions`, `get_reactions`,
`list_alerts`, `get_recent_activity`. Paginated tools accept `limit` + `cursor` (pass the prior
response's `next_cursor`) and `before`/`after`/`since` bounds.

## Verify end-to-end

```bash
make db-stats   # row counts; messages climb as you browse Slack
# raw: sqlite3 ~/.local/share/slacker/slacker.db 'select count(*) from messages;'
```

To explore the data by hand (schema + ready-to-run queries), see
[`querying.md`](querying.md).
