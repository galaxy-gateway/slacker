# Architecture

## Data flow

1. **Scrape** — `content/scraper.js` runs a `MutationObserver` on the Slack message list. New/changed
   message rows are parsed (`thread-reader.js` helpers + `selectors.js`) into normalized objects.
   The open thread pane is scraped separately into a `thread` frame.
2. **Relay** — content scripts `chrome.runtime.sendMessage` to the **service worker**, which owns the
   single WebSocket to the daemon, dedupes nothing (daemon upserts), and queues while disconnected.
3. **Ingest** — `slacker-daemon` accepts the WS connection, deserializes frames
   (`protocol.rs` → `Inbound`), and upserts channels/messages/reactions into SQLite (`db.rs`).
4. **Alerts** — for each ingested message/thread-reply/reaction the daemon runs `alerts::evaluate`
   against the active rules; matches are written to the `alerts` table and pushed back to the
   extension as an `alert` frame → `chrome.notifications`.
5. **Serve** — `slacker-mcp` is spawned by an agent's MCP client, opens the same SQLite file
   read-side, and answers `tools/call` requests over stdio JSON-RPC.

## Why two binaries

A stdio MCP server is spawned by the agent client and exits when that session ends. The extension's
WebSocket needs an always-on listener. One process can't be both, so:

- **`slacker-daemon`** — long-lived, the only writer.
- **`slacker-mcp`** — short-lived per session, read-only.

They share `~/.local/share/slacker/slacker.db` (override with `SLACKER_DB`). SQLite **WAL** mode
(`db::open`) allows the concurrent writer + reader without lock contention.

## Live command relay (#9/#10)

Reads go direct-to-SQLite, but **live actions** (scrape-on-demand, write-as-user, file download)
need the daemon to drive the browser and the per-session MCP process to trigger it. Two hops:

1. **daemon ↔ MCP** — a Unix **control socket** (`control.rs`, default
   `~/.local/share/slacker/control.sock`, override `SLACKER_CONTROL`). `slacker-mcp` connects as a
   client (`control::call`) and sends `{action, args}`; the daemon runs it and returns `{ok, data|error}`.
2. **daemon ↔ extension** — the daemon assigns a `command` an id, pushes it over the WS via a
   per-connection **writer task** (mpsc-fed, so the daemon can send unprompted), registers a oneshot
   in a `pending` map, and awaits the matching `command_result` (15s timeout). The service worker
   answers `ping` directly and forwards other actions to the active Slack tab's content script.

`get_extension_status` (MCP) exercises the whole chain with a `ping`. Future write/scrape tools ride
the same relay.

`navigate_and_send` (MCP, #9 + #23) is a **composite**: one MCP tool call makes two control calls in
sequence — `navigate` (open the channel so its composer is the target) then `write`/`send_message`
(gated). The write gate stays authoritative; a failed navigate short-circuits before any send.

## Goal-aware triage (Phase 8)

The semantic layer that lets an agent know what *matters*, built on top of the scraping pipeline.

- **Goal registry (#82)** — a workspace-global `goals` table (migration `0010_goals.sql`):
  `title`, `description`, `priority` (0 = highest, mirrors the issue p-labels), `enabled`, timestamps.
  It is the **relevance yardstick** that per-message triage and goal-scoped rules measure against.
  Deliberately dumb — no `pattern`/auto-matching, because semantic judgement is the agent's job.
  MCP tools: `list_goals` (read, direct SQLite), `add_goal` / `update_goal` / `delete_goal`.
  The writes are **local-governance** writes (DB only, never touch Slack) — same category as
  `mute_thread` / `set_retention_policy`: they ride the control socket to the daemon (the sole
  writer) and are audited in `data_actions` with `scope='goal'`. Prefer `update_goal(enabled=false)`
  over `delete_goal` to soft-disable and keep history.
- **Per-message triage (#83)** — `message_triage` (migration `0011_triage.sql`), one current row per
  message keyed by `(channel_id, ts)`: `status` (irrelevant | handled | needs_action | delegated |
  watching, validated via `models::TriageStatus` before any write), `goal_id` (the goal that
  justified it, NULL = general), `reason`, `decided_by` (Phase 9 attribution), `decided_at`. A side
  table, not columns on `messages`, so retention/`forget_thread` can wipe message rows without losing
  judgement history. MCP tools: `triage_message` (upsert one), `bulk_triage` (one decision → many,
  cap 200), `untriage_message` (reverse), `get_triage` (read). Writes ride the control socket, audited
  in `data_actions` with `scope='message'`. Re-triaging upserts (latest wins).
- **Agent decision log (#84)** — `agent_decisions` (migration `0012_agent_decisions.sql`), an
  append-only history of *why* the agent acted: `action` (triaged_irrelevant, untriaged, replied,
  reacted, …), `reason`, `goal_id`, `decided_by`, timestamp. Distinct from `message_triage` (current
  state, one row per message), `outbound_actions` (what was sent), and `data_actions` (local data
  ops). Many rows per message. Every triage mutation auto-inserts a decision row, and the write tools
  (`send_message` / `reply_in_thread` / `add_reaction`) take an optional `reason` that logs one too.
  Read via `list_decisions` (filters: channel / ts / goal_id / action / since; id-based cursor,
  newest-first). It is never updated and retention leaves it alone, so judgement survives even when
  the underlying message is purged (`forget_thread`).
- **Triage-aware reads (#85, the payoff)** — message-list read tools (`get_channel_history`,
  `get_recent_activity`, `search_messages` incl. the FTS path, `get_mentions`, `get_user_activity`)
  now hide messages triaged `irrelevant`/`handled` by default and carry two params: `include_triaged`
  (show them anyway) and `triage_status` (return ONLY that status — e.g. `needs_action` = the
  worklist). Filtering is a correlated `NOT EXISTS` on the triage PK applied before LIMIT, so the FTS
  plan and pagination cursors are unchanged. Every returned message gains a `triage` field
  ({status, goal_id, reason, …} or null) so the agent sees prior state and never re-judges blind.
  `needs_action`/`delegated`/`watching` are NOT hidden — the default view is untriaged + active.
  Still to do under #85: thread-list (`list_threads`) root exclusion and `get_channel_summary` count
  exclusion.
- **Triage queue + per-agent cursor (#87)** — `get_triage_queue` returns the ranked worklist in one
  call: a single `db.rs` UNION query over four sources with a rank column — 1 unacknowledged alerts,
  2 mentions of `me`, 3 new replies in subscribed (or, with `me`, participated) threads past
  `last_seen_ts`, 4 new root messages — deduped per message keeping the strongest rank, ordered rank
  then ts. It composes the #85 visibility rules: muted channels/threads, excluded threads, and
  `irrelevant`/`handled` triage are all excluded. Each item carries a `source` tag
  (alert | mention | thread | new) plus the usual `triage` and `files[]`. Identity (`me`) comes from
  the caller — the DB stores none, so the mention/participant tiers are off without it.
  The cursor is a `settings` row `triage_cursor:<agent>` holding an **`ingested_at`** watermark
  (NOT message ts — a late-scraped old message must still enter the queue). `get_triage_queue`
  starts from `max(since, cursor)` and returns `max_ingested_at`; the agent advances explicitly via
  `set_cursor` after draining (never auto — a crashed run must not skip messages). Reads go direct
  to SQLite; `set_cursor` rides the control socket and is audited in `data_actions`
  (`scope='cursor'`). The default agent label is `default`; Phase 9 attribution (#88) supplies real
  session names. The wake loop: `get_triage_queue` → triage/act on each item → `set_cursor` with the
  returned `max_ingested_at`.
- Still to land in Phase 8: goal-scoped alert rules (#86) — `get_triage_queue` gains a `goal_id`
  filter once alerts carry one. See the issue for the design.

## Unattended autonomy & write governance (Phase 9)

- **Agent attribution (#88)** — every audit row answers *who*. `slacker-mcp` generates a session id
  at startup (`mcp-<pid>-<epoch>`) and reads an optional friendly agent name from
  `SLACKER_AGENT_NAME`; both ride every control-socket request as top-level fields
  (`control::Identity`) and the daemon stamps them into `outbound_actions` / `data_actions`
  (migration `0013_attribution.sql`: `agent`, `session_id` columns, empty on pre-attribution rows)
  and into `message_triage.decided_by` / `agent_decisions.decided_by` (agent name if set, else
  session id — `Identity::label()`). Non-MCP callers get fixed labels: popup-driven data actions
  stamp `agent='popup'`, the daemon's own retention timer stamps `agent='daemon'`. Identity is
  audit-only — never trusted for authorization. The #87 triage cursor defaults its agent label to
  `SLACKER_AGENT_NAME` when set (never the session id — cursors must survive across runs), so two
  named agents automatically keep separate cursors. Surfacing: `list_outbound_actions` returns the
  new fields and takes an `agent` filter. Register one MCP entry per agent persona, e.g.
  `claude mcp add slacker --env SLACKER_AGENT_NAME=interactive -- <bin>` vs a `triage-cron`
  registration, and identical actions stay distinguishable in the audit log.
- **Approval queue (#89)** — the middle write mode between per-write confirm and full auto.
  `WriteConfig.mode`: `confirm` (in-page dialog, the old default) | `queue` | `auto` (the old
  `skip_confirm`, which is kept as a legacy field — `effective_mode()` derives the mode for
  configs stored before it existed). In `queue` mode `execute_write` runs the gate as usual, then
  parks the write in `outbound_actions` as status `queued` with its full `args_json` (migration
  `0014_queue.sql`) and returns `{queued, id}` — nothing touches Slack. Write flow:
  `MCP send_message → gate → [confirm: relay+dialog | queue: park | auto: relay] → audit`.
  Approval is **human-only by construction**: the popup's WS frames `query_queued` /
  `resolve_queued` (protocol v7) are the only path that can flip queued → sent; the control
  socket deliberately has no equivalent, so no agent can approve its own writes. Approve
  **re-runs the gate with the current policy** (a channel pulled from the allowlist after
  queueing blocks at approval), claims the row with a guarded queued-only transition (a resolve
  racing the TTL sweep or a double-click fires at most once), then relays with `skip_confirm`
  (the popup click IS the confirm). Reject → `rejected`, terminal. A 60s daemon timer expires
  rows older than `queue_ttl_secs` (default 24h) — a stale reply is worse than none. Agents get
  exactly one queue verb: `cancel_queued` withdraws their OWN proposals (attribution-checked,
  #88). Parked states (queued/rejected/expired/canceled) do not consume the rate limit; the
  re-gate at approval counts only real sends. Gotcha for future write paths: resolving from the
  WS read loop deadlocks — the approve relay round-trips a `command`/`command_result` on that
  same socket, so `Inbound::ResolveQueued` spawns the resolution and pushes the refreshed
  `queued_list` when it completes.

## Lifecycle gotchas

- **MV3 service-worker termination.** The SW is killed after ~30s idle. We mitigate with
  `chrome.alarms` (~25s) that wakes it and reconnects/pings, plus exponential-backoff reconnect and
  an outbound queue. A dropped socket is normal and self-heals.
- **Single connection.** The SW is the only WS owner even with multiple Slack tabs; content scripts
  only message the SW. Avoids N sockets per N tabs.
- **Files (#34/#35/#36).** The scraper captures file/snippet attachment metadata (name, url,
  thumb, is_snippet) into a `files` table keyed by `(channel_id, ts)`, and folds app/bot block-kit
  text into the message body (#51). Bytes are downloaded only on demand: the `download_file` MCP
  tool resolves the url from the table and relays to the extension **service worker**, which fetches
  with the user's Slack auth (extension origin + `*.slack.com` host permission bypasses page CORS),
  returns base64, and the daemon writes it under `SLACKER_FILES_DIR` and records `local_path`.
  Agents see files via `list_files`/`get_file` and inline `files[]` on every message read.
- **Channel rotator (#47).** Slack web only mounts the open channel's message list, so multi-channel
  coverage otherwise means keeping N tabs open. The rotator drives ONE dedicated background Slack
  tab through a watch-list (`slackerWatchlist` in `chrome.storage`). The **loop lives in the content
  script** (`content/rotator.js`): once started it advances stops back-to-back (navigate → dwell →
  next) with no gap, so rotation cadence is decoupled from the ~25s keepalive and survives MV3
  service-worker death. The SW (`rotateTick`) only **reconciles** each keepalive tick — reads config
  fresh from storage, picks a Slack tab that is **not** the user's focused tab (never hijacks live
  navigation), pushes `startRotation` (config) to that one driver, and sends `stopRotation` to every
  other Slack tab so exactly one loops. (Earlier versions ran one stop per tick, leaving a long
  connected-idle gap between channels.) The popup nudges the SW (`rotatorChanged`) to reconcile
  immediately on enable/disable/config change. The content loop client-side-navigates by clicking
  the sidebar channel link (no full reload, so the scraper survives) and dwells so `scraper.js`
  ingests the rendered window.
  Thread capture rides the separate `scrape_thread` path (#32). **Read-state caveat:** navigating
  into a channel marks it read in Slack — so the rotator is off by default and opt-in via the popup,
  with the side effect surfaced there. New sidebar selectors live in `selectors.js`; the cursor is
  `slackerRotatorCursor`.
- **Timestamps.** Slack message `ts` (e.g. `1717600001.002`) is the stable per-message key and the
  thread root id. `UNIQUE(channel_id, ts)` dedupes re-scrapes; upserts refresh text/reactions.
- **Thread registry (#30).** Threads are first-class rows in the `threads` table
  `(channel_id, root_ts, reply_count, last_ts, participants, root_text, subscribed, first_seen,
  last_updated)`, not just messages sharing a `thread_ts`. The daemon calls `db::refresh_thread`
  whenever a thread frame or a channel message carrying a `thread_ts` lands, recomputing the rollup
  from the authoritative `messages` table so it stays correct under partial scrapes. When an alert
  fires on a message/reply/reaction the daemon auto-follows its thread (#31) — `auto_follow`
  subscribes the root (`thread_root` resolves reply→`thread_ts`, top-level→`ts`). `subscribed` is
  the re-scrape work-list (`db::subscribed_threads`) for headless capture (#32) — the daemon relays
  a `scrape_thread` command per subscribed thread (on a timer gated by `SLACKER_RESCRAPE_SECS`, off
  by default since opening a thread marks it read, and on demand via the `scrape_thread` MCP tool);
  the extension opens the root's reply bar, scrapes the pane, and pushes a `thread` frame that
  refreshes the registry. Thread state (#33)
  is exposed via MCP: `list_threads`/`get_thread` are registry-backed and return `resolved` (a
  heuristic — a check-mark reaction on the root), `new_reply_count` (replies newer than
  `last_seen_ts`), `subscribed`, and participants. Agents clear the unread count with the
  `mark_thread_seen` tool, which (like all writes) routes through the control socket so the daemon
  stays the only writer — it sets `last_seen_ts` and touches nothing in Slack. On startup
  `seed_thread_registry` backfills rows for threads ingested before the registry existed. The legacy
  `list_threads`-by-grouping query remains for the older code path but the MCP reads now use the
  registry.

- **Local data governance (#53).** Two independent axes over stored data, both daemon-side (the
  daemon stays the only writer) and **never touching Slack**, so they bypass the write-gate and are
  audited in their own `data_actions` table (separate from `outbound_actions`, which is for Slack
  writes). Soft exclude (#54): an `excluded` flag on `threads` hides a thread from default MCP reads
  (`list_threads`/`thread_states` filter `excluded = 0` unless `include_excluded`) without deleting
  anything — reversible via the `exclude_thread`/`include_thread` tools, which relay
  `set_visibility` through the control socket. Mute (#55): `muted` flags on `threads`/`channels`,
  cached in the daemon as in-memory sets and checked on the hot ingest path — `process` drops a
  muted target's frames before storing and the re-scrape sweep skips muted threads, so they stop
  growing the store (existing rows kept). Hard purge (#56): the `forget` action deletes a scope's
  rows (message/thread/channel) and unlinks file blobs, or with `files_only` clears just the blobs +
  `local_path` keeping re-downloadable metadata; `dry_run` previews counts + bytes. Retention (#59)
  reuses the purge path.

## Components & contracts

- Wire contract: `extension/src/shared/protocol.js` ⇆ `server/src/protocol.rs` ⇆ `docs/ws-protocol.md`.
  Keep all three in sync when adding a frame type.
- DOM contract: `extension/src/content/selectors.js` is the only place Slack's DOM shape is encoded.
