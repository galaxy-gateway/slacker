# Troubleshooting & common issues

## Popup stays disconnected with an auth warning (#93)

The daemon refuses connections without the shared token. The popup **Status** tab shows
*Daemon rejected the token* or *No token set*.

1. Print the daemon's token: `make token` (file: `~/.local/share/slacker/token`). If it says no token
   exists yet, start the daemon once (`make serve`) to mint it.
2. Paste it into **Daemon token** → **Save token** in the popup. The status should go green.
3. On a 4001 close the extension stops auto-reconnecting on purpose (no point looping on a bad
   token); saving a new token clears that and reconnects immediately.
4. Token mismatch usually means the daemon's token file was regenerated (e.g. deleted) or you set
   `SLACKER_TOKEN` for the daemon but not in the popup. Make both sides agree.
5. The MCP server reads the token file beside `SLACKER_DB` automatically — if MCP control calls fail
   with *invalid control token*, make sure `slacker-mcp` runs as the same user with the same
   `SLACKER_DB`, or set `SLACKER_TOKEN` in its environment.

## Nothing is being captured / DB stays empty

1. **Daemon running?** `./target/release/slacker-daemon` should log `listening ws://127.0.0.1:8765`.
2. **Popup shows "connected"?** If "disconnected", the SW can't reach the daemon — check the port,
   firewall, and that `WS_URL` in `extension/src/shared/protocol.js` matches `SLACKER_WS_ADDR`.
3. **On a Slack page?** Content scripts only run on `https://app.slack.com/*` / `https://*.slack.com/*`.
4. **Service worker asleep?** Open `chrome://extensions` → Slacker → *service worker* → inspect.
   The `chrome.alarms` keepalive should wake it within ~25s; reload the extension to force it.

## Scraping broke after a Slack update (selectors)

This is the expected failure mode of DOM scraping. Slack changed its markup.

- **Fix in one place:** `extension/src/content/selectors.js`. Open Slack, DevTools → inspect a
  message row, find the new `data-qa`/class, and update the matching selector.
- The most breakage-prone: `messageContainer`, `sender`, `timestampLink` (+ `timestampTsAttr`),
  `textBody`, `reactionPill`. Prefer `data-qa="..."` hooks over CSS classes — they survive longer.
- After editing, reload the extension and reload the Slack tab.
- **Record what broke and the fix here** (date, old → new selector) so the next break is faster.

### Selector change log
- **2026-06-09 (v0.38.2) — org-wide search box is now a Quill contenteditable.** Slack replaced the
  search modal `<input>` with a Quill editor: `div[data-qa="texty_input"][aria-label="Query"]`
  (class `ql-editor`). Symptoms: `search_slack` failed with `search input not found ...`. Fixes in
  `selectors.js` (`searchInput` now matches the contenteditable, keyed by `aria-label=Query` to
  avoid the message/reply composers which share `data-qa=texty_input`) and `search.js` (insert text
  via `execCommand("insertText")` for contenteditable instead of the `HTMLInputElement.value`
  setter, which is a no-op on a div). Result rows are `[data-qa="search_result"]` / `.c-search_message`;
  long results are collapsed and the full text is absent from the DOM until the per-row
  `[data-qa="search_expand"]` ("Show more") is clicked — `search.js` now clicks all of them before
  scraping (`searchResultExpand`).

## UI selector warnings (the ⚠ badge / status bar)

- Selector-miss warnings (UI-health, #64) show in the **popup → Status tab** as a unified **Issues**
  list (selector breakage, protocol mismatch, and per-component selector misses), not inline in the
  in-page status line. Each selector row shows the component, the selector, a hit count, and a
  relative timestamp, with **copy** (copies `component: selector (×N)` for a bug report) and **✕**
  (ignore this one) buttons; an **Ignore all for session** button appears when 2+ are active. The
  bottom bar shows a small **⚠ badge** (and an amber dot) when there are active warnings; click it to
  open the Status tab.
- **Ignore** records the current miss count per component (`slackerUiHealthIgnored`); the warning
  stays hidden until that selector misses *again* (count increases), so a genuinely new break still
  surfaces.
- Health state is rehydrated from `chrome.storage` on page load, so a miss recorded in a prior
  session is cleared once the selector recovers (a later `ok()` can find and delete it). If a warning
  seems stuck, reload the Slack tab and trigger the relevant action once to let it clear.

## Org-wide search (search_slack) fails or returns truncated text

- **`search input not found after opening search`** — the top-nav search button opens on the
  pointer/mouse event sequence, NOT on a bare `click` event, so `element.click()` never opens it
  (verified live: `.click()` leaves the modal closed; `pointerdown→mousedown→pointerup→mouseup→click`
  opens it). `run()` (`content/search.js`) dispatches that full sequence via `realClick()`. The
  button also *toggles*, so `run()` retries once to recover from a click that closed an already-open
  modal, and on the `/search` results view the field is absent until the trigger is clicked. If it
  still fails, the search field selector is stale — re-probe the live DOM (the field is
  `div[data-qa="texty_input"][aria-label="Query"]`) and update `searchInput` in `selectors.js`.
- **`search button not found and Cmd/Ctrl+G fallback failed`** — the top-nav search button was
  absent (narrow/responsive layout collapses it into a menu, or a fullscreen surface like a huddle
  hides it) and the keyboard-shortcut fallback did not open the field either (synthetic key events
  are `isTrusted:false`, so Slack may ignore them). Widen the window / leave the huddle, or update
  `searchTrigger` if the button moved.
- **Results truncated (end with `... Show more`)** — Slack only puts the full text in the DOM once
  the row is expanded. `search.js` clicks every `[data-qa="search_expand"]` before scraping; if text
  is still cut off, that selector changed.
- **Fewer results than Slack shows** — the results list is virtualized; only rendered rows are
  scraped. Raise `limit` and/or scroll the list; deeper pagination is not yet implemented.

## Alerts not firing

- Rules are pushed on connect and on edit. Reconnect (reload extension) after adding rules if the
  daemon started later.
- `regex` rules with invalid syntax silently never match — test the pattern.
- `mention` with an empty pattern matches any `@`; set a handle (e.g. `cody`) to narrow.
- Inspect stored rules/alerts: `sqlite3 ~/.local/share/slacker/slacker.db 'select * from alert_rules; select * from alerts;'`

## MCP server returns nothing / agent can't see tools

- `slacker-mcp` logs to **stderr** only (stdout is the JSON-RPC channel). Run it manually and pipe a
  request to sanity-check:
  ```bash
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' | ./target/release/slacker-mcp
  ```
- Empty results usually mean the daemon hasn't ingested that channel yet — browse it in Slack first.
- The MCP server reads the same `SLACKER_DB`; if you overrode it for the daemon, set it for the MCP
  registration too.

## Backfill stops early or misses messages

- Backfill (popup → "Backfill this channel") drives the virtualized scroll container up. If it
  reports "reached channel start" too soon, the list lost focus or Slack stalled lazy-loading —
  keep the Slack tab focused and rerun. Dedupe (`UNIQUE(channel_id, ts)`) makes reruns safe.
- Very long channels hit the ~800-batch safety cap ("hit max scrolls"); just run it again to
  continue from where the rendered window now sits.
- Scrolling too fast can skip rows on slow machines — the built-in settle delay (~750ms/batch)
  usually covers it; if you see gaps, scroll that range manually to fill them.

### Backfill stuck on "scrolling… 0 batches (oldest ts ?)"

- That frozen reading is the placeholder the popup writes on Start; if it never advances, the
  `startBackfill` message never reached the content script, so the scroll loop never ran.
- Most common cause: the **active tab is not a Slack page** (Slack is in another tab/window, or the
  focused tab is something else). The popup sends to the active tab only. As of v0.8.2 it checks the
  tab is a `*.slack.com` page and reports `open and focus a Slack channel tab first` instead of
  faking a running state — focus the Slack channel tab and rerun.
- v0.8.2 also makes `backfill.js` self-reporting: it emits `starting` the instant the loop is live
  and surfaces any thrown error as `error: …`. So a real stall now shows a reason rather than a
  silent freeze. If you still see `0 batches` with no `starting`, reload the unpacked extension so
  the updated content script loads.
- `oldest ts ?` on its own (with batches climbing) just means the `messageContainer` selector isn't
  matching the rendered rows — check `selectors.js` against the current Slack DOM.

## Write tools do nothing / "compose box not found"

- Writes are **off by default**. Enable in the popup's Write policy and turn **dry-run off** to
  actually send (dry-run returns what it *would* do). Check `list_outbound_actions` / the
  `outbound_actions` table for the status + reason of each attempt.
- "compose box not found" / "thread pane not open": the target channel/thread must be **open and
  focused** in the Slack tab — write actions drive the visible composer.
- Every write also shows an **in-page confirm dialog**; cancelling reports "user declined".
- The DOM mechanics (Quill editor insert, send button, reaction picker) are the fragile part; if a
  send silently fails, the selectors in `content/actions.js` / `selectors.js` likely need updating
  for the current Slack UI. `add_reaction`/`mark_read` are best-effort.

## Write policy keeps resetting / daemon stays `enabled: false`

- Symptom: toggle the Write-policy checkboxes in the popup, reopen, and they snap back to defaults
  (enable off, dry-run on, block on); `get_write_config` still reports `enabled: false` even though
  you changed it.
- Cause (fixed v0.8.1): the popup only messaged the service worker and never persisted to
  `chrome.storage` itself, and the worker re-pushed only **rules** (not write policy) on reconnect.
  Since MV3 idle-kills the worker ~30s, a successful toggle was lost on the next recycle and the
  daemon never re-received it.
- Fix: popup now `chrome.storage.local.set({ slackerWriteConfig })` on every change; the worker
  loads `slackerWriteConfig` on startup and re-enqueues `SET_WRITE_CONFIG` on every (re)connect.
- If still stuck: confirm the extension is actually connected (`get_extension_status` →
  `connected: true`). A dead socket means no policy reaches the daemon regardless of the checkboxes.
  Reload the unpacked extension after updating so the new service worker is loaded.

## Write times out / audit logs `failed` but the message actually sent

- Symptom: `send_message` returns `command 'send_message' timed out` (or earlier
  `Receiving end does not exist`), `list_outbound_actions` shows the row as `failed`, yet the
  message is visible in Slack. You clicked the in-page confirm **after** the error appeared.
- Cause (fixed v0.9.0): the in-page confirm is a native blocking `confirm()`. The content script
  cannot reply to the daemon until you click, but the daemon's relay timeout was a flat 15s — meant
  for fast DOM ops, not a human decision. A confirm slower than 15s tripped the timeout: the daemon
  removed the pending entry, recorded `failed`, and then dropped the real `command_result` when it
  finally arrived. The DOM action still ran on OK, so the message sent — a false-negative audit.
- Fix:
  - Confirm-required writes now get a longer relay budget (`CONFIRM_TIMEOUT`, 180s) so a normal
    human confirm completes inside the window and the true outcome is recorded.
  - New write-policy setting **Skip in-page confirm** (`skip_confirm`). When on, the daemon stamps
    the relayed write and the content script skips `confirm()` entirely, so the DOM action runs in
    well under a second — no timeout, accurate audit. The gate is still authoritative; this only
    removes the last in-page checkpoint.
- `Receiving end does not exist` specifically means the service worker reached the tab but no content
  script was listening — the extension was reloaded after the Slack page loaded. Reload the Slack
  tab to re-inject the content script.

## Backfill stuck at `0 batches (oldest ts ?)`

- Symptom: the popup Backfill control says `scrolling… 0 batches` and never advances; no older
  history lands in the DB.
- Cause (fixed across v0.9.0–v0.9.2, #42): three issues stacked.
  1. Slack's sidebar (channels/DMs) renders the **same** `.c-virtual_list__scroll_container` class as
     the channel message list, so a bare `document.querySelector` could grab the wrong list. Also the
     done-check required `scrollTop <= 1`, which the virtualized container never reports.
  2. (v0.9.1) The element matching the message-list selector is the **full-height inner content** — it
     reports `scrollHeight === clientHeight`, so it is *not* the scrolling box. The real scroller is an
     **overflow ancestor**. Writing `scrollTop` on the inner element did nothing, and the
     `scrollHeight <= clientHeight` guard then declared the channel fully loaded. (Confirmed via
     `extension/tools/diag-selectors.js`: every matched list had `sh === ch`.)
  3. (v0.9.2) **State deadlock.** `slackerBackfill` persists in `chrome.storage` across reloads. A
     stale `{running:true}` from an earlier click made the popup hide **Start** (it hides whenever
     `running`), and `stopBackfill` only flipped the in-memory flag without writing storage — so Stop
     could not clear it. The popup was stranded showing an inert Stop forever. Fix: `stopBackfill`
     now writes `{running:false, done:true}` to storage, and `backfill.js` resets any stale
     `running:true` on load.
- Fix: `backfill.js` resolves the message-bearing list (`messageListEl()`, scoped to `messagePane`,
  must contain a `message_container`), then drives the element that *actually* scrolls — the list
  itself if it scrolls, otherwise the nearest overflow ancestor (`scrollableUp()`). `topTs()` is
  scoped to that scroller and the done-check no longer gates on `scrollTop`.
- If still stuck after updating: **reload the unpacked extension AND the Slack tab** (content scripts
  only re-inject on tab reload), and run `extension/tools/diag-selectors.js` in the page console. If
  no matched list reports `scrollable=true` and no ancestor scrolls, the scroller selector needs
  updating in `selectors.js` for the current Slack build.

## Rotator switches channels but captures nothing (status: "no scroller" / "tab hidden")

- Symptom: the rotator navigates + dwells, but the latest messages are not captured and the pill
  shows `dwelling (no scroller)` or `tab hidden`.
- Cause: **Slack does not render a hidden (background) tab's message list** — `document.hidden` is
  true for any tab that is not the active/foreground tab of its window, and Slack throttles it. With
  no rows mounted there is nothing to scroll or scrape.
- Fix: the rotation tab must be **visible** — the **active tab of a separate window** (an unfocused
  window is fine; its active tab still renders). A background tab in the same window as your active
  tab will not work. Pin that visible tab with the popup's "Pin this tab", or let auto-pick prefer a
  visible (`active`) Slack tab. `scrollToBottom` reports `tab hidden …` when it detects this.

## Rotator (#47) does not switch channels

- Symptom: the rotator is enabled but the background tab never navigates; popup status stays
  `nav-failed`.
- Cause (fixed v0.17.1): the sidebar has no `<a href>` and the channel id is not where the first
  selectors looked. The real DOM: the virtual-list item carries `id` / `data-item-key` = the channel
  id, the inner row carries `data-qa-channel-sidebar-channel-id`, and the name span is
  `data-qa="channel_sidebar_name_{name}"`. Slack client-routes on a **click** of the row (no href).
- Fix: `rotator.js` resolves the row by `data-qa-channel-sidebar-channel-id` / `data-item-key` (id)
  or `channel_sidebar_name_{name}` / text (name), then clicks it and waits for the route to change.
- Known limitation: the sidebar is **virtualized** — a watch-list channel that is scrolled out of
  the sidebar is not in the DOM, so it can't be clicked. Keep watch-list channels starred/visible,
  or this needs a sidebar-scroll-to-find pass (follow-up).

## Where are downloaded files stored / download fails

- File **metadata** (name, url, thumb, is_snippet) lives in the `files` table in the SQLite DB.
  File **bytes** are only on disk if you downloaded them (#35) via the `download_file` MCP tool —
  under `SLACKER_FILES_DIR` (default `~/.local/share/slacker/files/{channel}/{ts}_{name}`); the row's
  `local_path` records where. Cap is `SLACKER_MAX_DOWNLOAD_BYTES` (default 10 MiB).
- The fetch happens in the extension **service worker**, not a content script: only the extension
  origin (with `*.slack.com` host permission) sends the Slack session cookies and can read
  `files.slack.com` cross-origin. A content-script fetch would be CORS-blocked.
- If download fails: `HTTP 401/403` → the Slack tab is logged out or the file url expired (re-scrape
  the message). `file too large` → raise `SLACKER_MAX_DOWNLOAD_BYTES`. `no Slack tab connected` →
  open app.slack.com. `no files attached to that message` → metadata never captured (see the file
  selector section / run the diag).

## Threads / messages filed under a bogus "Threads" or "unknown" channel

- Symptom: `list_channels` shows a channel named `Threads` with id `unknown` (or `threads`), and
  `list_threads` for a real channel is empty even though you have threads there.
- Cause (fixed v0.13.1, #47): channel attribution came from the page URL. In a normal channel/thread
  route that works, but Slack's aggregated **Threads** view (and Activity/Later) has URL
  `/client/TEAM/threads` — no source channel — so everything scraped there was filed under that
  non-channel route instead of the channel each message actually came from.
- Fix: attribute each message to its **own permalink** instead — the timestamp link points at
  `/archives/{CHANNEL}/p{TS}` (`thread-reader.channelOf`). Used by both the message scraper and the
  thread scraper. The page URL is used only when it is a real channel id (C…/G…/D…); messages that
  cannot be attributed are dropped rather than mis-filed, so no bogus channel rows are created.
- The bogus `Threads`/`unknown` channel from before the fix lingers in the DB. It is harmless
  (no real messages route to it anymore); `make db-reset` clears it if you want a clean slate.
- Verify with `extension/tools/diag-selectors.js`: `sample timestamp href` should contain
  `/archives/C…`. If it does not on your Slack build, `channelOf` needs the current permalink shape.

## Duplicate or stale messages

- Dedupe is `UNIQUE(channel_id, ts)`; re-scrapes upsert (refresh text/reactions). A message edited in
  Slack updates on next scroll into view.

## Two daemons / port in use

- `Address already in use` → another daemon is running, or set a different `SLACKER_WS_ADDR` (and
  update the extension `WS_URL`).
