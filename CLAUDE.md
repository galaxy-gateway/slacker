# CLAUDE.md

Follow the issue coordination rules in [AGENTS.md](AGENTS.md).

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Attribution
- Do NOT add any AI/Claude attribution to anything: no `Co-Authored-By: Claude`, no
  "Generated with Claude Code", no tool credit in commits, PRs, issues, code comments, or docs.
- This overrides the global instruction to append `Co-Authored-By` to commits.

## Commits
- Claude may stage and commit directly. Use GPG-signed commits (`git commit -S`) and verify the
  signature succeeded (`git log --show-signature -1`); if signing fails or no key is configured, do
  not commit — provide a copy/paste **commitizen-style** message instead and let the user commit.
- Use **commitizen-style** subjects.
- Include the new version in the subject (e.g. `(v0.2.0)`) and reference the relevant issues
  (`Closes #N`) in the body.
- NEVER put a double-quote character (`"`) anywhere in the recommended commit message — not in the
  subject, not in the body, not even inside a DOM selector or attribute (write
  `data-qa=channel-sidebar-channel`, not `data-qa="channel-sidebar-channel"`). No escape characters
  either. This is absolute: scan the whole message before presenting it and strip every `"`.
  Refer to code/identifiers in plain text or with backticks, never with `"..."`.

## Commands
`make` (self-documenting — `make help` lists all targets). Run from repo root.

- `make build` / `make release` — build the Rust server (debug / optimized).
- `make serve` — run the always-on daemon (release). `make run` for debug.
- `make smoke` — end-to-end test: boots daemon on a temp DB, drives it over WebSocket with a
  Node client, asserts ingest + alert + MCP read. **This is the main integration test.**
- `make test` — `cargo test` (server unit/integration tests).
- `make lint` — `cargo clippy --all-targets -D warnings`. `make fmt` — `cargo fmt`.
- `make db-stats` / `make db-reset` / `make db-path` — inspect/clear the SQLite DB.
- `make mcp-register` — `claude mcp add slacker -- <release>/slacker-mcp`.

Direct cargo (run inside `server/`): `cargo test <name>` for a single test;
`cargo build --bin slacker-daemon` / `--bin slacker-mcp` to build one binary.
Override config via env: `SLACKER_DB`, `SLACKER_WS_ADDR`, `RUST_LOG` (Makefile forwards these).

Test the MCP server by hand (stdout is the JSON-RPC channel; logs go to stderr):
```bash
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' | server/target/debug/slacker-mcp
```

## First-time setup (fresh clone)

Onboarding a new developer? Walk them through this. The full prose version is `docs/setup.md`;
this is the short path. Every step is a `make` target — run from the repo root.

**Prerequisites:** Rust stable toolchain (`cargo`), Google Chrome/Chromium with Developer mode, and
an MCP-capable agent client (Claude Code, Claude Desktop). Verify with `cargo --version`.

```bash
git clone https://github.com/galaxy-gateway/slacker.git && cd slacker
make smoke          # 1. sanity-check the server half end-to-end (no Chrome needed) -> prints PASS
make release        # 2. build optimized slacker-daemon + slacker-mcp
make serve          # 3. run the daemon in the foreground (keep it running; mints the auth token)
make token          # 4. print the daemon auth token (paste into the extension popup Status tab)
make mcp-register   # 5. register slacker-mcp with Claude Code / opencode (SCOPE=user|project)
```

Then load the extension: `chrome://extensions` → Developer mode → **Load unpacked** → `extension/`.
Open `app.slack.com`; the daemon fills the DB as you browse. Confirm with `make db-stats`.

To keep the daemon always-on instead of `make serve` in a terminal: `make install-service` installs
the binaries and loads a launchd agent that runs it at login (macOS). `make uninstall-service` to
remove. The DB lives at `~/.local/share/slacker/slacker.db` (`make db-path`); reset with
`make db-reset`. Common breakage (DOM selectors, dead service worker) is in
`docs/troubleshooting.md`.

## Architecture

Pipeline: **Slack web DOM → Chrome extension → WebSocket → Rust daemon → SQLite → stdio MCP → agent.**

**Two Rust binaries, one shared SQLite file (WAL).** This split is the central design decision: a
stdio MCP server is spawned per agent session and dies with it, but the extension's WebSocket needs
an always-on listener. So:
- `slacker-daemon` (`server/src/bin/daemon.rs`) — always-on, the **only writer**. Accepts the
  extension's WS connection on `127.0.0.1:8765`, deserializes frames into `protocol::Inbound`,
  upserts to SQLite, runs `alerts::evaluate` on every message/thread-reply/reaction, and pushes
  `alert` frames back to the extension.
- `slacker-mcp` (`server/src/bin/mcp.rs`) — spawned per session, **read-only**. Hand-rolled JSON-RPC
  2.0 over newline-delimited stdio (no SDK). Opens the same DB read-side and answers `tools/call`.

Shared lib (`server/src/`): `db.rs` (sqlx pool, WAL, migrations, all queries), `models.rs` (DB rows
+ wire structs), `protocol.rs` (WS frame enums — the extension contract), `alerts.rs` (rule engine:
keyword/regex/mention/channel/reaction), `control.rs` (Unix control socket), `safety.rs`
(write-as-user policy). DB path `~/.local/share/slacker/slacker.db` (`SLACKER_DB`).

**Write safety (#22):** writes are default-deny. Every outbound write must pass
`safety::evaluate` (enabled / dry-run / broadcast-block / channel allowlist / rate limit) via the
daemon's `write_preflight`, which records the outcome in `outbound_actions`. Policy lives in
`settings.write_config`, set from the popup. Flow: MCP `send_message`/`reply_in_thread`/
`add_reaction`/`mark_read` → control `write` → daemon `execute_write` (gate → relay → audit) →
extension `content/actions.js` (in-page confirm → DOM action). `preview_write` runs the gate without
sending. The gate is authoritative in the daemon; MCP cannot bypass it.

**Live command relay (#9/#10):** reads go direct-to-SQLite, but live/write actions go
MCP →(`control.sock`)→ daemon →(WS `command`/`command_result`)→ extension. The daemon's per-WS
**writer task** (mpsc) lets it push frames unprompted; a `pending` oneshot map matches results by id
(15s timeout). `get_extension_status` exercises the chain. Write/scrape tools ride the same path.

**Chrome extension (MV3, `extension/`).** DOM scraping — no Slack tokens/API.
- `content/scraper.js` — `MutationObserver` on the message list; parses messages/reactions.
- `content/thread-reader.js` — scrapes the open thread pane.
- `content/selectors.js` — **every** fragile Slack selector is isolated here; UI-breakage fixes go
  in this one file only.
- `background/service-worker.js` — the **single** WebSocket owner (one connection even across
  multiple Slack tabs). MV3 kills idle service workers (~30s), so it uses `chrome.alarms` (~25s)
  keepalive + exponential-backoff reconnect + an outbound queue while disconnected.
- `popup/` — connection status + alert-rule CRUD (persisted in `chrome.storage`, pushed via
  `set_rules`).

**Wire contract lives in three files that MUST stay in sync:**
`extension/src/shared/protocol.js` ⇆ `server/src/protocol.rs` ⇆ `docs/ws-protocol.md`. Adding a
frame type means editing all three.

## Conventions
- All fragile Slack DOM selectors live only in `extension/src/content/selectors.js`.
- Schema changes go in a new `server/migrations/000N_*.sql` (the `db::open` loader splits on `;` and
  runs each statement; statements must be idempotent — `CREATE TABLE IF NOT EXISTS`, etc.).
- Message `ts` (string, e.g. `1717600001.002`) is the per-message key and thread root id; it sorts
  chronologically. `ingested_at`/`matched_at`/`last_seen` are epoch seconds (when Slacker saw it).
- The MCP server (`slacker-mcp`) must keep stdout pure JSON-RPC — all logs go to stderr.
- Document plans/issues/debugging in `docs/`. Phased roadmap is `docs/roadmap.md`; open work is
  tracked as GitHub issues on `galaxy-gateway/slacker` (labels: `phase:N`, `area:*`, `safety`).
- Always bump the version as part of the code change itself — edit `server/Cargo.toml` (semver:
  patch=fix, minor=feature, major=breaking) in the same commit as the change, and include the new
  version in the commit message. Don't defer the bump to a separate follow-up commit.
