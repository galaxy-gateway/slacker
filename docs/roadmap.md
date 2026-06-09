# Roadmap — feature enhancements

Status: phases 0–3, 5, 6 shipped; phase 7 in progress; phases 8–10 proposed (epics #79, #80, #81).
Original baseline (v0.1.0): DOM-scrape extension → WS → daemon (SQLite + alert engine) → stdio MCP
read tools. Items are grouped by phase; each notes *what / why / where / approach / risk*.

Source-of-truth files referenced:
- Extension: `extension/src/content/{scraper,selectors,thread-reader}.js`,
  `extension/src/background/service-worker.js`, `extension/src/popup/*`,
  `extension/src/shared/protocol.js`
- Server: `server/src/{db,models,protocol,alerts}.rs`, `server/src/bin/{daemon,mcp}.rs`
- Contract: `docs/ws-protocol.md`

---

## Phase 0 — foundation: bidirectional control relay (enabler)

Today data flows one way (extension → daemon) and the MCP server only **reads** SQLite. Writing as
the user, on-demand scraping, and live thread fetches all require the daemon to *ask the extension to
do something* and the MCP process to *trigger that from an agent call*. Build this first.

- **What:** request/response command channel, two new hops.
  1. **daemon ↔ extension** (over existing WS): `command{id, action, args}` →
     `command_result{id, ok, data?, error?}`. Pending-request map + timeout in the daemon.
  2. **MCP ↔ daemon** control socket: daemon listens on a unix socket
     (`~/.local/share/slacker/control.sock`, TCP fallback); `slacker-mcp` connects as a client for
     live/write ops. Reads stay direct-to-SQLite.
- **Why:** decouples the per-session MCP process from the always-on daemon while letting agents drive
  the live browser tab.
- **Where:** new `server/src/control.rs` (socket server + client), `protocol.rs` (`Command`,
  `CommandResult` frames), `service-worker.js` (command dispatch), `docs/ws-protocol.md`.
- **Approach:** actions are named + versioned (`scrape_channel`, `scrape_thread`, `send_message`,
  `reply_thread`, `add_reaction`, `mark_read`, `download_file`). Daemon assigns `id`, forwards to a
  connected extension, awaits `command_result` with a 15s timeout, relays to the MCP caller.
- **Risk:** no extension connected → return a clear "no live Slack tab" error. Multiple tabs → pick
  one (the most-recently-active; track via `hello`/heartbeat).

---

## Phase 1 — MCP tools (read side, high value, low risk)

- **FTS5 full-text search.** *What:* replace `LIKE` with a `messages_fts` virtual table.
  *Why:* ranked, fast, phrase/prefix queries. *Where:* migration `0002_fts.sql`, `db::search`,
  triggers to keep FTS in sync on insert/update. *Risk:* FTS5 must be present (bundled in the sqlx
  sqlite build — verify, else fallback).
- **Cursor pagination + time ranges.** Add `before`/`after` (ts) + `cursor` to `get_channel_history`,
  `search_messages`, `get_recent_activity`. *Why:* large channels exceed one response.
- **`list_threads`.** Threads with reply counts / last-reply time / participants for a channel.
  *Where:* derived query over `messages.thread_ts`.
- **`get_channel_summary`.** Returns counts, top participants, active threads, unanswered questions
  heuristics, time span — structured, not prose (agent writes the prose). Pairs with prompts (Phase 4).
- **`get_user_activity`.** All messages by a user across channels in a window.
- **`get_reactions` / `get_mentions`.** Direct lookups (mentions of me, top-reacted messages).
- **Structured tool output.** Return typed JSON content blocks (not just pretty-printed text) so
  agents parse reliably. *Where:* `mcp.rs::handle_tool_call`.

---

## Phase 2 — MCP server capabilities: resources + prompts + notifications

- **MCP resources.** Expose channels/threads as readable resources
  (`slacker://channel/{id}`, `slacker://thread/{id}/{ts}`) via `resources/list` + `resources/read`.
  *Why:* agents can attach a thread as context without a tool round-trip. *Where:* `mcp.rs` (new
  methods), advertise `resources` capability in `initialize`.
- **MCP prompts.** Server-provided prompt templates via `prompts/list` + `prompts/get` (see Phase 4).
- **`notifications` capability / live alerts to the agent.** When the control channel exists, push new
  alerts to a subscribed MCP client as `notifications/message`. *Why:* agent reacts to a fired alert
  without polling `list_alerts`.
- **Tool annotations.** Mark read tools `readOnlyHint: true`, write tools `destructiveHint`, so clients
  can gate them.

---

## Phase 3 — writing as the user (⚠ outward-facing, gated)

> Sends content into real Slack as you. Irreversible and visible to others. Every write tool is
> **confirmation-gated and opt-in** — see safety model below.

- **Tools (via Phase 0 relay → extension DOM action):**
  - `send_message(channel, text)` — type into compose box, submit.
  - `reply_in_thread(channel, thread_ts, text)` — open thread, post reply.
  - `add_reaction(channel, ts, emoji)` — hover → react.
  - `mark_read(channel, ts?)` — clear unread.
  - `set_status` / `set_presence` (optional).
- **Where:** new `extension/src/content/actions.js` (compose/submit/react via `selectors.js` hooks),
  service-worker command dispatch, daemon write-tool handlers, `mcp.rs` write tools.
- **Safety model (required):**
  - Global **read-only by default**; writes disabled until enabled in the popup (`writeEnabled` flag).
  - Per-call **confirm**: extension shows an in-page confirm (or popup toast) before submitting,
    unless the user set an allowlist (e.g. only specific channels, only reactions).
  - **Dry-run** mode: tool returns the exact action it *would* take without sending.
  - **Audit log** table `outbound_actions(ts, action, channel, text, status, confirmed_by)`.
  - Rate limit + block `@channel`/`@here` unless explicitly allowed.
- **Risk:** Slack ToS / workspace automation policy — document prominently; this is a personal tool.
  DOM submit is fragile (selectors); failures must surface, never silently "succeed".

---

## Phase 4 — prompts (agent ergonomics)

Server-provided MCP prompt templates (`prompts/get`) + a documented prompt cookbook.

- **`catch_me_up`** — args: `since`, optional `channel`. Composes from `get_channel_summary` +
  `list_alerts`.
- **`thread_digest`** — summarize a thread, extract decisions / action items / open questions.
- **`draft_reply`** — given a thread + intent, draft a reply (pairs with `reply_in_thread` dry-run).
- **`whats_blocking`** — scan watched channels for unanswered questions / @-mentions of me.
- **`daily_standup`** — my activity + threads I'm in since yesterday.
- **Where:** `mcp.rs` prompt registry; cookbook in `docs/prompts.md` with copy-paste agent phrasings.

---

## Phase 5 — threads (depth)

- **Thread registry + subscriptions.** `threads` table (root ts, channel, reply_count, last_ts,
  participants, subscribed). *Why:* track threads as first-class, not just rows sharing `thread_ts`.
- **Auto-follow.** When an alert fires on a message, auto-subscribe its thread; the extension
  periodically re-scrapes subscribed threads (on-demand via Phase 0 `scrape_thread`).
- **Complete reply capture.** Current scrape only sees the open pane. Add: request the extension to
  open + scrape a thread headlessly (background fetch of the pane) for subscribed threads.
- **Thread state.** Detect resolved/unresolved, new-since-last-seen, participant joins.
- **Where:** `db.rs` (threads table + queries), `alerts.rs` (auto-subscribe hook),
  `thread-reader.js` (programmatic open/scrape), `list_threads`/`get_thread` MCP tools.

---

## Phase 6 — images & files

- **Capture attachments.** Scrape file/image blocks: filename, mimetype, Slack URL, dimensions,
  thumb URL, message ts. *Where:* `selectors.js` (file blocks), `scraper.js` (emit `file` frames),
  new `protocol.rs` `IngestFile`, `files` table.
- **Optional local download.** Via Phase 0 `download_file` the extension fetches the asset (it holds
  the Slack session cookie) and streams bytes to the daemon → stored under
  `~/.local/share/slacker/files/` with a DB pointer. Off by default (disk + privacy).
- **Expose via MCP.** `list_files(channel?, since?)`, `get_file(id)` (returns path/URL/metadata);
  optionally as MCP **resources** so an agent can read an image directly.
- **OCR / alt-text (stretch).** Run OCR on downloaded images; index text into FTS so `search_messages`
  finds text inside screenshots. *Risk:* heavy dep — make it an optional feature flag.
- **Schema:** `files(id, channel_id, ts, name, mime, slack_url, local_path, bytes, width, height,
  ocr_text, ingested_at)`.

---

## Phase 7 — extension experience

- **Options page.** Full settings: daemon URL, capture on/off per workspace, write-enable + allowlist,
  file-download toggle, rule manager with regex tester. *Where:* new `extension/src/options/*`,
  `options_page` in manifest.
- **Richer popup.** Live connection + queue depth (have), plus: ingested-today counter, current
  channel, "scrape this channel now" / "scrape this thread now" buttons (Phase 0 `scrape_*`),
  pause/resume capture.
- **Selector-break detection.** When a scrape yields zero containers on a page that clearly has
  messages, surface a visible warning ("Slacker may be broken by a Slack update — see
  troubleshooting") instead of silent emptiness. *Where:* `scraper.js` health check + popup badge.
- **Multi-workspace.** Tag every frame with workspace/team id; daemon namespaces channels by
  workspace. *Where:* `scraper.js` parse team id from route, `channels.workspace`, queries.
- **Capture coverage.** Scroll-to-backfill helper (auto-scroll a channel to pull older history into
  the DB), with a bounded limit + progress in popup.
- **Onboarding.** First-run popup: check daemon reachable, link setup docs, test notification.
- **Resilience.** Replace `chrome.alarms` keepalive with a more robust strategy if MV3 drops the
  socket too often (e.g. offscreen document holding the WS); evaluate.

---

## Phase 8 — goal-aware triage & relevance (epic #79)

End goal: an agent that manages the workspace needs to know what *matters*. Today everything is
ingested and the agent re-evaluates every thread each session; there is no place to store goals, no
per-message relevance state, and no record of why something was deemed irrelevant. The closest
primitives (`threads.excluded`, `threads.muted`, `channels.muted`) are structural, not semantic.

- **Goal registry** (#82). `goals` table (title, description, priority, enabled) + CRUD MCP tools.
  *Why:* relevance is meaningless without a yardstick. Kept dumb on purpose — semantic matching is
  the agent's job, not the schema's. *Where:* migration `0010_goals.sql`, `db.rs`, `mcp.rs`.
- **Per-message triage** (#83). `message_triage` side table keyed `(channel_id, ts)`: status
  (`irrelevant` / `handled` / `needs_action` / `delegated` / `watching`), goal_id, reason.
  Tools: `triage_message`, `bulk_triage`, `untriage_message`. *Why:* decide once, persist forever.
- **Decision log** (#84). Append-only `agent_decisions` (message, goal, action, reason) — the *why*
  behind every triage call and write. Audit + the agent's cross-session memory.
- **Triage-aware reads** (#85). All message-returning tools default-exclude `irrelevant`/`handled`;
  `include_triaged` / `triage_status` params override. **The payoff item** — without it triage is
  inert metadata. Returned messages carry their triage state so the agent never re-judges blind.
- **Goal-scoped alert rules** (#86). `goal_id` on `alert_rules`/`alerts` + new `goal_candidate` rule
  kind that feeds candidates to the agent for semantic judgment instead of paging the human.
- **Triage queue + cursor** (#87). `get_triage_queue` — one ranked worklist call (alerts > mentions >
  watched threads > new) — plus a per-agent `ingested_at` cursor so each run starts where the last
  stopped.
- **Risk:** filter-by-default changes read-tool semantics — document visibility rules precisely;
  FTS join must not lose the index (query-plan test).

---

## Phase 9 — unattended autonomy & write governance (epic #80)

The write gate is built for an attended session: per-write in-page confirm, or `skip_confirm` which
removes the human entirely. Unattended operation needs the middle mode plus accountability.

- **Agent attribution** (#88). Session id + `SLACKER_AGENT_NAME` threaded through every control
  request; stamped on `outbound_actions` / `data_actions` / triage rows. Do first — cheap, and
  everything later wants it.
- **Approval queue** (#89). New write-policy mode `queue`: gate runs, then the write parks as
  status `queued`; human approves/rejects in batch from the popup (re-gated on approval, TTL
  expiry). Approval authority stays human-only — no MCP tool can flip queued → sent.
- **Per-tool write tiers** (#90). Per-tool mode/allowlist overrides: reactions `auto`, replies
  `queue`, channel messages `queue` + allowlist. Lets autonomy ramp gradually.
- **Undo path** (#91). Capture sent-message ts/permalink onto the audit row; `retract_message`
  deletes own messages (gated, attribution-checked). Bounds the permanence of mistakes.
- **Scheduled runs** (#92). `get_pending_count` cheap wake-check, `triage_run` MCP prompt, and
  `docs/autonomy.md`: the wake → drain queue → triage vs goals → propose writes → advance cursor
  loop, with the recommended starter policy.
- Also in scope: **#49** (navigate + verify target channel before write — wrong-channel guard).
- **Risk:** approval queue touches all three protocol files + popup; stale queued writes are worse
  than none (hence TTL); DOM-based retract is fragile — scope to delete-own-message only.

---

## Phase 10 — security & reliability hardening (epic #81)

An agent acting on partial or attacker-influenced data is the failure mode this phase prevents.

- **Socket auth** (#93). Shared token (file mode 0600, `SLACKER_TOKEN` override) required in the WS
  `hello` and on every control request; enforce 0600 on socket/DB/token; startup perm audit. Closes
  the any-local-process injection hole. Do first.
- **Threat model doc** (#94). `docs/threat-model.md` — prompt injection via Slack message content is
  the headline attack; maps each containment layer to the feature implementing it (goals-not-messages
  as instruction source, gate, queue, tiers, attribution, retraction) and names accepted residual
  risks.
- **Ingest staleness watchdog** (#95). Content-script heartbeat (visibility + per-selector match
  counts) + daemon staleness check → named-selector issue on the popup Status tab;
  `get_extension_status` gains `stale` / `broken_selectors` so autonomous runs report instead of
  acting on a frozen view.
- **Coverage watermarks** (#96). `channels.oldest_ts` + `backfill_done` maintained by contiguous
  backfill runs; summaries expose coverage; history queries past the watermark return
  `coverage_warning`. Distinguishes "no discussion" from "never scraped".
- **Queue-loss accounting** (#97). Service-worker outbound queue drops (cap 5000) and SW-death
  losses are counted and reported on reconnect — no more silent DB holes.
- **Tests** (#98, extends #45). Safety-gate e2e smoke scenarios (dry-run / disabled / allowlist /
  broadcast / rate-limit / queue) with frame-level assertions, plus jsdom selector fixture tests so
  a `selectors.js` break fails `make test-ext` instead of production.
- **Risk:** token rollout must fail visibly (Status-tab issue), not silent reconnect-loop; fixture
  tests need a mechanical injectable-root refactor of the parsers.

---

## Cross-cutting

- **Tests.** Extend `scripts/smoke.sh` per phase; add Rust unit tests for `alerts::evaluate`, FTS
  search, control-relay round-trip. `make test` should cover the server.
- **Migrations.** Each schema change is a new `server/migrations/000N_*.sql` (applied in order by
  `db::open`; current loader splits on `;`).
- **Protocol versioning.** Bump a `protocol_version` in `hello`/`ack`; daemon warns on mismatch so a
  stale extension is detected.
- **Docs.** New `docs/prompts.md` (cookbook). Update `docs/ws-protocol.md` for every new frame,
  `docs/querying.md` for new tables, `docs/architecture.md` for the control relay.

## Suggested order / priority

1. **Phase 0** (relay) — unblocks 3, 5, 6 live features. ✅
2. **Phase 1** (read tools + FTS) — immediate agent value, low risk. ✅
3. **Phase 4 + Phase 2 prompts/resources** — ergonomics on top of richer reads.
4. **Phase 5** (threads) and **Phase 6** (files) — depth. ✅
5. **Phase 3** (write-as-user) — highest value but gate carefully; ship after relay + safety model. ✅
6. **Phase 7** (extension UX) — ongoing, interleave.
7. **Phase 8** (triage) — the semantic layer; start with #82 + #83 (independent, small) → #85 → #87.
8. **Phase 9** (autonomy/governance) — #88 first (cheap), #89 before any unattended writes.
9. **Phase 10** (hardening) — #93 + #94 early (cheap, close real holes); #95/#98 before relying on
   scheduled runs; interleave with 8/9 rather than after.

## Open decisions (confirm before building)

- Write-as-user: always-confirm vs allowlist-based auto-send? Block `@channel`/`@here` outright?
- File download: default off (privacy/disk) — agreed? Where to cap size?
- Multi-workspace: needed now, or single-workspace assumption fine for v1?
- OCR: worth the dependency weight, or skip?
- Keep stdio-only MCP, or add HTTP/SSE for always-on multi-agent (ties into notifications)?
