# Threads page: scraping + backfill (v0.43.0)

The built-in **Threads page** (sidebar → Threads) is Slack's aggregated view of every thread you
follow. Slacker scrapes it passively whenever it is showing and can actively sweep it end-to-end
(`scrape_threads_page` MCP tool / popup button), pulling every followed thread — root, replies,
reactions, files — into the local store and auto-subscribing each one.

## Why a dedicated module

The page breaks both assumptions the channel scraper makes:

1. **No channel in the URL.** The view mounts at `/client/{TEAM}` (no channel slot), so
   `parseChannelId()` is useless there. Detection is DOM-based: `[data-qa="threads_view"]`.
2. **Reply rows are not roots.** The page renders each thread inline (root + replies as sibling
   rows). `scraper.js` parses any `message_container` it sees with `thread_ts: null` — on this page
   that filed replies as fake root messages. `scraper.js` now skips the whole surface
   (`container.closest(S.threadsView)`), and `content/threads-page.js` owns it.

## How attribution works

The view's virtual-list rows carry structured ids (verified against live Slack):

| id pattern | meaning |
|---|---|
| `threads_view_heading-{CID}-{ROOT_TS}` | thread header (channel name link) |
| `threads_view_root-{CID}-{ROOT_TS}` | root message row |
| `threads_view_load_older-{CID}-{ROOT_TS}` | Show-N-more-replies row |
| `threads_view_{CID}-{ROOT_TS}-{REPLY_TS}` | one reply row |
| `threads_view_footer-{CID}-{ROOT_TS}` | reply composer row |

`threads-page.js` parses these ids for channel id, `thread_ts`, and reply ts — no permalink
sniffing, no flexpane opening. Rows are grouped per `{CID}:{ROOT_TS}` into standard `thread`
frames (root = `replies[0]`), deduped by content signature like the scraper's thread dedup, and
sent through normal ingest.

## Auto-subscribe

Frames from this surface carry `source: "threads_page"`. Since the page only shows threads the
user follows, the daemon mirrors that into the registry: after `refresh_thread`, it sets
`subscribed = 1` for the thread. Subscribed threads feed the background re-scrape timer
(`SLACKER_RESCRAPE_SECS`) and `list_threads` filtering.

## Backfill sweep

`SlackerThreadsPage.backfill()` (popup button or the `scrape_threads_page` command):

1. Navigates to the Threads view via the sidebar item (`[data-qa="channel_sidebar_vall_threads"]`)
   if not already showing.
2. Scrolls the list top → bottom (older threads load downward), bounded by `MAX_SCROLLS` (300,
   capped lower via the tool's `max_scrolls`).
3. Before each scroll step, clicks every Show-more-replies button one at a time — re-querying after
   each click because the virtual list unmounts rows — and emits after each click so partial
   expansions are captured before they scroll out. Per-thread click cap: 30.
4. Stops when the bottommost row is stable for several rounds with no expanders left, on the
   scroll cap, or on Stop.

Progress goes to `chrome.storage.local.slackerThreadsBackfill`
(`{running, done, scrolls, threads, reason}`); the popup's Capture tab renders it.

Fire-and-forget on the daemon side (same pattern as `scrape_channel_threads`): the MCP tool returns
`{started, note}` immediately and threads stream in as they render.

## Read-state caveat

Opening the Threads view can clear Slack's Threads unread badge. The sweep expands replies in
place (no flexpane, no per-thread open), so it adds no read-marking beyond viewing the page —
milder than `scrape_channel_threads`, which opens every thread pane. The MCP tool description
carries the warning.

## Limits

- Slack retains only a window of threads in this view; very old threads simply stop loading. Full
  channel history still needs `scrape_channel_threads` per channel.
- Truncated bodies: the sweep clicks Show-more expanders first; a reply whose text still ends
  truncated is skipped rather than allowed to clobber a fuller copy already in the DB
  (`upsert_message` overwrites text).
- Background tabs: like the rotator, Slack does not render a hidden tab's list — the sweep needs
  the tab visible.

## Touch points

- `extension/src/content/threads-page.js` — the module (new)
- `extension/src/content/selectors.js` — `threadsView*`, `sidebarThreadsNav`, `messageShowMore`
- `extension/src/content/scraper.js` — threads-view skip guard
- `extension/src/content/actions.js` — `scrape_threads_page` handler, `navigate` accepts
  `threads`, `current_view` reports `kind: threads_page`
- `extension/src/popup/` — Backfill Threads page button + status
- `server/src/protocol.rs` — `IngestThread.source` (additive)
- `server/src/bin/daemon.rs` — auto-subscribe on ingest; `scrape_threads_page` control action
- `server/src/bin/mcp.rs` — `scrape_threads_page` tool
- `scripts/smoke.sh` — asserts a `source: threads_page` frame auto-subscribes
