# Alerts and mentions — how they actually work

The popup's **Alerts** tab and the `mention` rule kind are confusing on their own, because the UI
only shows the *inputs* (a kind + a pattern) and none of the machinery behind them. This doc is the
machinery: what a rule is, where it runs, how it matches, and where a fired alert ends up.

## TL;DR

- The extension does **not** scrape "mentions" or "alerts." It scrapes every message it renders and
  streams the raw text to the daemon.
- An **alert rule** is a `(kind, pattern, channel_filter)` triple you create in the popup. The daemon
  evaluates every ingested message/reply/reaction against your rules and records a row in the
  `alerts` table for each one that fires.
- A fired rule does two things: pushes an `alert` frame back to the extension (which raises a Chrome
  desktop notification) and persists an `alerts` row your agent can read later via the
  `list_alerts` MCP tool.
- `mention` is **plain substring matching on message text** — not Slack's real user-id mention
  encoding. See [Caveats](#caveats); this is the part the UI hides and the most common surprise.

## The pipeline

```
Slack DOM ──scrape──▶ extension ──ws message frame──▶ daemon
                                                        │  alerts::evaluate(message, rules)
                                                        ├─▶ INSERT into alerts table  ──▶ list_alerts (MCP)
                                                        └─▶ alert frame ──ws──▶ extension ──▶ chrome.notifications
```

1. **Scrape (extension).** `content/scraper.js` watches the message list with a `MutationObserver`
   and emits a `message` frame per rendered message (sender, channel, `ts`, text). It is generic —
   there is no alert/mention awareness in the page at all. Reactions and thread replies arrive as
   their own frames the same way.

2. **Rules pushed to the daemon.** Whatever you enter in the popup's **Alerts** tab is persisted in
   `chrome.storage` and pushed to the daemon as a `set_rules` frame — on every connect and on every
   edit (`background/service-worker.js`). The daemon holds the rule set in memory; **if no rules are
   set, nothing ever fires.**

3. **Evaluate (daemon).** On every ingested message, thread reply, and reaction the daemon runs
   `alerts::evaluate` (`server/src/alerts.rs`). Each enabled rule is checked; every rule that fires
   produces one `Match`.

4. **Record + notify.** For each match the daemon inserts a row into the `alerts` table
   (`rule_id`, `channel_id`, `ts`, `summary`, `matched_at`, `acknowledged`) and pushes an `alert`
   frame back over the WebSocket. The service worker turns that frame into a `chrome.notifications`
   desktop popup.

## Rule kinds (what the popup dropdown means)

The **Alerts** tab has a `kind` dropdown and a single pattern field (`pattern / channel / @user`).
Here is exactly what each kind does in `alerts::evaluate`:

| UI label | `kind` | Pattern field | Fires when |
|----------|--------|---------------|------------|
| keyword | `keyword` | a word/phrase | message text contains the pattern (case-insensitive substring). Empty pattern never fires. |
| regex | `regex` | a regex | the regex matches the message text. An invalid regex is inert (never fires) — it is not an error. |
| mention / DM | `mention` | `@handle` or `handle` (or empty) | text contains the handle (leading `@` stripped, case-insensitive substring). **Empty pattern = any message containing an `@`** — this is how `@here`/`@channel`/`@everyone` get caught. |
| channel activity | `channel` | — (use channel_filter) | any message arrives. Pair with a channel filter, or it fires on everything. |
| reaction / thread reply | `reaction` | — | a reaction is added, or a thread reply arrives. |

**Channel filter.** Every rule can be scoped to one channel (by id or name). If set, the rule is
skipped for events in other channels before the kind is even checked. Empty = all channels.

## Where fired alerts show up

A fired rule lands in two places:

- **Desktop notification.** The `alert` frame triggers a `chrome.notifications` entry titled like
  `#general — keyword` with a summary like `bob: we should deploy now`. This is ephemeral.
- **The `alerts` table → `list_alerts` MCP tool.** Every fire is persisted. Your agent reads them
  with `list_alerts` (supports `since` and `unacked_only`). Alerts carry an `acknowledged` flag so a
  triage flow can mark them handled. This is the durable record; the notification is just the nudge.

The popup's **Alerts** rail badge shows the **number of rules** you have configured — not the number
of alerts that have fired. The fired-alert count is in the **stats** frame (`alerts: N`).

`list_alerts` is distinct from the `get_mentions` MCP tool: `get_mentions` scans stored message
*text* on demand and is independent of whether you ever created a `mention` rule.

## Caveats

- **`mention` is dumb substring matching, not real Slack mentions.** Slack encodes a true
  at-mention as a user-id token (e.g. `<@U123ABC>`), not as the literal string `@cody`. The daemon
  matches the visible text, so:
  - A rule `@cody` fires when the rendered message text contains `cody` — including someone typing
    your name without actually tagging you.
  - It does **not** resolve Slack user IDs, so it cannot distinguish a real tag of *you* from a
    mention of someone with a similar handle.
  - `@here` / `@channel` / `@everyone` are caught via the empty-pattern "any `@`" path, not by name.
- **Scope it or it is noisy.** A bare `channel` rule, or a `mention` rule with an empty pattern,
  fires on a large fraction of traffic. Add a channel filter and a specific handle.
- **No rules = no alerts.** Rules live in the extension and are pushed to the daemon; a fresh install
  has none.
- **Only what you view is evaluated.** The daemon can only evaluate messages the extension actually
  scraped, which is only what you (or the rotator/backfill) loaded in the browser. Alerts are not a
  server-side subscription to all of Slack.

## Source map

| Concern | File |
|---------|------|
| Scrape messages | `extension/src/content/scraper.js` |
| Rule CRUD UI | `extension/src/popup/popup.html`, `extension/src/popup/popup.js` |
| Push rules / handle alert frame | `extension/src/background/service-worker.js` |
| Rule evaluation | `server/src/alerts.rs` |
| Persist + query alerts | `server/src/db.rs` (`list_alerts`) |
| Wire frames (`set_rules`, `alert`, `stats`) | `docs/ws-protocol.md`, `server/src/protocol.rs` |
