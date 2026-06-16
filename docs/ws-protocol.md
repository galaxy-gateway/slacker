# WebSocket protocol (extension ↔ daemon)

Transport: WebSocket text frames, one JSON object per frame, shape `{ "type": ..., "data": {...} }`.
Endpoint: `ws://127.0.0.1:8765` (default). Source of truth: `extension/src/shared/protocol.js` and
`server/src/protocol.rs` — keep this doc in sync with both.

**Protocol version:** current `9` (`SLACKER_PROTOCOL.VERSION` / `protocol::PROTOCOL_VERSION`). v2 added
the `command` / `command_result` relay frames; v7 (#89) the `query_queued` / `resolve_queued` /
`queued_list` approval-queue frames; v8 (#93) made `hello` carry a required `token`. The
extension sends `protocol_version` in `hello`; the daemon returns its version in `ack` and logs a
warning on mismatch, and the extension popup shows a warning. Bump it when a frame shape changes
incompatibly.

## Authentication (#93)

The daemon mints a 32-byte shared token on first run (`~/.local/share/slacker/token`, mode 0600;
`SLACKER_TOKEN` overrides). The **first frame** on every connection must be a `hello` carrying the
matching `token`; anything else — wrong/missing token, or a non-`hello` first frame — is closed with
WebSocket code **4001** before it can touch the DB. The extension stores the token (pasted once in
the popup) and sends it on every (re)connect; on a 4001 close it surfaces an auth issue and stops
reconnect-looping until the token is updated. The control socket (`control.sock`) requires the same
token as a `token` field on each request and is chmod 0600. Token model is localhost single-user —
not TLS, not multi-user.

## Extension → daemon

### `hello`
First frame after connect; authenticates (token), labels the workspace/user, declares the version.
```json
{ "type": "hello", "data": { "workspace": "acme.slack.com", "user": "cody", "url": "https://app.slack.com/...", "protocol_version": 8, "token": "<64-hex>" } }
```
A `hello` with a missing/invalid `token`, or any non-`hello` first frame, is closed with code `4001`.

### `message`
A channel message (root list). Reactions and file/snippet attachments may be included inline.
`text` includes attachment / block-kit text for app/bot messages (#51). `files` is metadata only —
no bytes (#34); `is_snippet` marks Slack code/text snippets.
```json
{ "type": "message", "data": {
  "channel_id": "C123", "channel_name": "general",
  "ts": "1717600001.002", "user": "bob", "text": "we should deploy now",
  "thread_ts": null, "permalink": "https://app.slack.com/client/T/C123/p1717600001002",
  "reactions": [ { "emoji": "wave", "count": 2 } ],
  "files": [ { "name": "diagram.png", "url": "https://files.slack.com/…", "mimetype": "", "thumb_url": "https://…", "is_snippet": false } ]
} }
```

### `thread`
Replies scraped from the open thread pane — or from the aggregated Threads page. `thread_ts` is the
root message ts. Each reply carries the same `files` metadata as a message (#34). The optional
`source` field (additive, no version bump) marks where the frame was scraped: `"threads_page"` means
the built-in Threads view, which only shows threads the user follows — the daemon auto-subscribes
those threads on ingest. Absent for flexpane/channel scrapes.
```json
{ "type": "thread", "data": {
  "channel_id": "C123", "channel_name": "general", "thread_ts": "1717600001.002",
  "replies": [ { "ts": "1717600002.003", "user": "carol", "text": "deploy approved", "reactions": [], "files": [] } ],
  "source": "threads_page"
} }
```

### `reaction`
A reaction change on a known message.
```json
{ "type": "reaction", "data": { "channel_id": "C123", "ts": "1717600001.002", "emoji": "thumbsup", "user": "alice", "count": 3 } }
```

### `set_rules`
Replace the daemon's alert rule set (sent on connect and on popup edits).
```json
{ "type": "set_rules", "data": { "rules": [ { "kind": "keyword", "pattern": "deploy", "channel_filter": null, "enabled": 1 } ] } }
```
Rule `kind`: `keyword` | `regex` | `mention` | `channel` | `reaction`.

### `set_write_config` (#22)
Update the write-as-user policy from the popup. Daemon persists it and replies `ack`.
```json
{ "type": "set_write_config", "data": { "enabled": false, "dry_run": true, "allowlist": [], "block_broadcast": true, "rate_per_min": 10, "mode": "confirm", "queue_ttl_secs": 86400, "skip_confirm": false, "tools": { "add_reaction": { "mode": "auto" }, "send_message": { "mode": "queue", "allowlist": ["#bot-sandbox"] } } } }
```
`mode` (#89): `confirm` (in-page dialog per write) | `queue` (gated writes park as `queued` for
human approval in the popup) | `auto` (gate-only, no human step). Empty/missing derives from the
legacy `skip_confirm` flag (true → auto, else confirm), which is kept for older popups.
`queue_ttl_secs` (default 86400): how long a queued write waits before expiring.
In `auto` mode the daemon stamps each relayed write with `skip_confirm` and the content script
bypasses the in-page confirm dialog. Confirm-required writes get a longer relay budget (the human
has to click), so a slow confirm is no longer mis-logged as `failed`.
`tools` (#90, optional): per-tool overrides for the four gated tools (`add_reaction`, `mark_read`,
`reply_in_thread`, `send_message`). Each entry may carry `mode` and/or `allowlist`; a missing entry
inherits global. An absent `mode` key within an entry also inherits global mode. `allowlist: []`
(present but empty array) means any channel for that tool; absent `allowlist` key inherits global.

### `data_action` (v3, #57)
A local data-governance action from the popup UI. `action` selects the daemon handler; `args`
carries its parameters. Same operations MCP reaches via the control socket, but extension-driven.
Local only — never touches Slack. Fire-and-forget (no result frame).
```json
{ "type": "data_action", "data": { "action": "set_mute", "args": { "scope": "channel", "channel_id": "C123", "muted": true } } }
```
`action`: `set_mute` (#55), `set_visibility` (#54), `forget` (#56).

### `query_stored` (v4, #58)
Extension → daemon: which of these message `ts` (in `channel_id`) are stored? Daemon replies
`stored_result`. Powers the in-page backed-up indicator.
```json
{ "type": "query_stored", "data": { "channel_id": "C123", "ts": ["1717600001.002", "1717600002.003"] } }
```

### `stored_result` (v4, #58)
Daemon → extension: the subset of the queried `ts` that are in the DB.
```json
{ "type": "stored_result", "data": { "channel_id": "C123", "stored": ["1717600001.002"] } }
```

### `query_thread_state` / `thread_state` (v5, #65)
Extension → daemon: a thread's governance flags? Daemon replies `thread_state`. Powers the inline
button's current-state display.
```json
{ "type": "query_thread_state", "data": { "channel_id": "C123", "thread_ts": "1717600001.002" } }
{ "type": "thread_state", "data": { "channel_id": "C123", "thread_ts": "1717600001.002", "muted": false, "excluded": false, "subscribed": true } }
```

### `query_stats` / `stats` (v6, #69)
Extension → daemon: store metrics? Daemon replies `stats`. The SW requests it on the keepalive tick;
the bottom bar displays it.
```json
{ "type": "query_stats" }
{ "type": "stats", "data": { "messages": 1234, "channels": 4, "threads": 30, "watched": 3, "files": 12, "files_downloaded": 5, "alerts": 2, "db_bytes": 3400000, "last_ingest_ts": 1717600001 } }
```

### `query_data_stats` / `data_stats` (v9, #115)
Extension → daemon: per-channel storage breakdown for the Data management tab. Daemon replies
`data_stats` with one entry per channel, heaviest (most messages) first. `bytes` is an approximate
lower bound (message `text` + `raw_json` lengths); on-disk file blobs are not counted. The SW
requests it on the keepalive tick and when the popup opens the Data tab; the popup renders per-row
counts plus a workspace total.
```json
{ "type": "query_data_stats" }
{ "type": "data_stats", "data": { "channels": [ { "channel_id": "C012ABC", "name": "general", "messages": 980, "threads": 22, "users": 14, "files": 7, "bytes": 412345 } ] } }
```

### `query_queued` / `resolve_queued` (v7, #89)
The approval queue. `query_queued` asks for writes awaiting approval (the SW also sends it each
keepalive tick); the daemon replies `queued_list`. `resolve_queued` approves or rejects one queued
write from the popup — approve re-runs the safety gate with the CURRENT policy, then relays;
reject is terminal. The daemon replies with the refreshed `queued_list` either way.
These frames are the ONLY path that can approve a queued write: approval authority is human-only
by construction — the control socket (MCP) deliberately has no equivalent, only `cancel_queued`
for an agent's own proposals.
```json
{ "type": "query_queued" }
{ "type": "resolve_queued", "data": { "id": 12, "approve": true, "reason": "" } }
```

### `ping`
Keepalive. Daemon replies `pong`.

### `command_result` (v2, #9)
Reply to a daemon-issued `command`, keyed by the same `id`.
```json
{ "type": "command_result", "data": { "id": 1, "ok": true, "data": { "pong": true }, "error": null } }
```

## Daemon → extension

### `ack`
Acknowledges `hello` / `set_rules`; carries the daemon's protocol version.
```json
{ "type": "ack", "data": { "protocol_version": 1 } }
```

### `alert`
A rule fired; the SW raises a `chrome.notifications` entry.
```json
{ "type": "alert", "data": { "rule_id": 1, "title": "#general — keyword", "summary": "bob: we should deploy now", "channel_id": "C123", "ts": "1717600001.002" } }
```

### `pong`
Reply to `ping`.

### `queued_list` (v7, #89)
Reply to `query_queued` and pushed after every `resolve_queued` (so the popup always re-renders
from daemon truth). Items oldest first — the order a human should review them. `ttl_secs` is the
current expiry policy. No args payload: the popup shows intent (who/where/what); the executable
args stay server-side.
```json
{ "type": "queued_list", "data": { "items": [ { "id": 12, "action": "send_message", "channel": "general", "text": "deploy is done", "agent": "triage-cron", "created_at": 1717600001 } ], "ttl_secs": 86400 } }
```

### `command` (v2, #9)
Ask the extension to perform an action and reply with a `command_result`. Issued when `slacker-mcp`
calls the daemon's control socket (#10). `ping` is answered by the service worker; other actions are
forwarded to the active Slack tab's content script.
```json
{ "type": "command", "data": { "id": 1, "action": "ping", "args": {} } }
```
Known `action`s: `ping`; `search_slack` (#48) — `args: { query, limit }` — drives Slack's own search
box and scrapes result rows, replying `{ query, count, results:[{channel, ts, user, text, permalink}] }`
(changes the tab's view); `navigate` (#9) — `args: { channel_id, name }` — drives Slack's
client-side routing to a channel and scrolls to the newest messages (reuses the rotator nav); the
write actions `send_message` / `reply_in_thread` / `add_reaction` / `mark_read` (#23/#24); `download_file` (#35) — `args: { url, max_bytes }`, handled in the **service
worker** (not a content script) so the fetch carries the user's Slack auth and bypasses page CORS to
`files.slack.com`; replies `{ bytes_b64, size, content_type }` which the daemon writes under
`SLACKER_FILES_DIR`; and `scrape_thread` (#32) — `args: { channel_id, thread_ts }` — which scrolls the channel to bring the
thread root into the virtualized DOM if needed, opens its pane, pushes a fresh `thread` frame, then
replies `{ scraped: N, thread_ts }`. It still requires the right channel to be open (cross-channel
positioning is the rotator's job, #47). `scrape_channel_threads` (#32) — `args: { channel_id }` —
sweeps the open channel newest→oldest, opening every thread root's pane so replies are captured
(the channel list never renders reply content). Fire-and-forget from the daemon: the `thread`
frames stream back through normal ingest. The backfill control (`startBackfill` with
`withThreads: true`) opens threads the same way as it scrolls. Both mark the opened threads read. The
daemon drives `scrape_thread` for every subscribed thread on a timer when `SLACKER_RESCRAPE_SECS`
is set (off by default, since opening a thread marks it read in Slack), and on demand via the
`scrape_thread` MCP tool.

`scrape_threads_page` — `args: { max_scrolls? }` — sweeps the built-in **Threads page** (the
aggregated view of every followed thread): navigates there via the sidebar item if needed, scrolls
the whole list (older threads load downward), and clicks each thread's Show-more-replies control so
older replies expand **in place** — no flexpane opening, so no per-thread read-marking beyond
viewing the page (which can clear the Threads unread badge). Fire-and-forget from the daemon:
`thread` frames stream back through normal ingest with `source: "threads_page"` and get
auto-subscribed. Progress is reported to `chrome.storage.local.slackerThreadsBackfill`; the popup's
Capture tab has a matching Backfill Threads page button (`startThreadsBackfill` /
`stopThreadsBackfill` tab messages). The Threads view mounts at `/client/{TEAM}` with no channel
slot in the URL, so detection is DOM-based (`[data-qa=threads_view]`); its virtual-list row ids
encode `{CHANNEL_ID}-{ROOT_TS}(-{REPLY_TS})`, which is where channel attribution and `thread_ts`
come from. `navigate` also accepts `channel_id`/`name` `"threads"` to open the view, and
`current_view` reports `{ kind: "threads_page" }` when it is showing.

`current_view` (#9) — `args: {}` — reports what the live tab is showing without mutating it: an open
thread pane wins over the channel behind it. Replies `{ kind: thread, channel_id, channel_name,
thread_ts }`, `{ kind: channel, channel_id, channel_name }`, or `{ kind: none, reason }`. Identity
only — the `summarize_open` MCP tool then reads the thread/channel content from the local store.
