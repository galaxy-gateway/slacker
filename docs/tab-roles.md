# Tab roles — passive scraping vs. automatic navigation

Two different things happen across Slack tabs, and they have different rules:

- **Passive scraping** (`content/scraper.js` — the `MutationObserver` message + thread-pane capture)
  runs in **every** tab. Whatever you manually open — a channel, a thread — is captured, including
  in your main tab. This is intended: Slacker scrapes everything you look at.
- **Automatic navigation** (`content/rotator.js` — the watch-list rotator that clicks channels and
  scrolls on a timer) runs in **one** designated background tab only. It must never switch channels
  or change threads under you while you are using a tab.

So the rule is: capture is everywhere, *automatic driving* is confined to a background tab.

## Which tab gets driven

The service worker picks the rotation tab in `pickScraperTab()`:

1. A **user-pinned** tab (popup "Pin this tab for rotation") always wins.
2. Otherwise an auto-picked Slack tab that is **not the focused tab**, preferring one that is the
   visible/active tab of another window (Slack does not render hidden background tabs).
3. If the only Slack tab open is the one you are using, rotation **pauses** by default — the active
   tab is never hijacked.

### Foreground fallback (opt-in)

If you have no spare tab but still want rotation, enable **"Rotate in my active tab if no other is
open"** in the popup. When that is on and only your focused tab exists, the rotator falls back to
driving it. The consequence is explicit: channels switch under you and get marked read in Slack.
The status bar shows a red **ROTATING THIS TAB** pill while this is happening. Default is off.

The designated tab id is stored as `slackerScraperTabId`; on-demand scrapes/writes
(`orderedSlackTabs`) also prefer it so agent-driven actions stay off your view when possible.

## Telling tabs apart

The bottom status bar (`content/statuspill.js`) shows a role pill only when the rotator is on:

- **ROTATION TAB** (green) — the background tab being auto-cycled; leave it open.
- **PRIMARY TAB** (slate) — the rotator is driving a background tab elsewhere, so this tab is yours
  and is left alone. Labeled positively so absence-of-pill is never mistaken for an unknown role.
- **ROTATING THIS TAB** (red) — foreground fallback is driving the tab you are using.
- **NO ROTATION TAB** (red) — rotator is on but has no tab to drive; open a 2nd Slack tab, pin one,
  or enable the foreground fallback. (Passive scraping of what you view still works.)
- No pill — rotator off, or a normal tab that is only scraping passively.

Re-designation runs on tab focus/activation/window-focus changes, on tab close, the 25s keepalive,
and on popup config/pin changes.
