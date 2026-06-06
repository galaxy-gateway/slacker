# WebSocket protocol (extension ↔ daemon)

Transport: WebSocket text frames, one JSON object per frame, shape `{ "type": ..., "data": {...} }`.
Endpoint: `ws://127.0.0.1:8765` (default). Source of truth: `extension/src/shared/protocol.js` and
`server/src/protocol.rs` — keep this doc in sync with both.

**Protocol version:** current `1` (`SLACKER_PROTOCOL.VERSION` / `protocol::PROTOCOL_VERSION`). The
extension sends `protocol_version` in `hello`; the daemon returns its version in `ack` and logs a
warning on mismatch, and the extension popup shows a warning. Bump it when a frame shape changes
incompatibly.

## Extension → daemon

### `hello`
First frame after connect; labels the workspace/user and declares the protocol version.
```json
{ "type": "hello", "data": { "workspace": "acme.slack.com", "user": "cody", "url": "https://app.slack.com/...", "protocol_version": 1 } }
```

### `message`
A channel message (root list). Reactions may be included inline.
```json
{ "type": "message", "data": {
  "channel_id": "C123", "channel_name": "general",
  "ts": "1717600001.002", "user": "bob", "text": "we should deploy now",
  "thread_ts": null, "permalink": "https://app.slack.com/client/T/C123/p1717600001002",
  "reactions": [ { "emoji": "wave", "count": 2 } ]
} }
```

### `thread`
Replies scraped from the open thread pane. `thread_ts` is the root message ts.
```json
{ "type": "thread", "data": {
  "channel_id": "C123", "channel_name": "general", "thread_ts": "1717600001.002",
  "replies": [ { "ts": "1717600002.003", "user": "carol", "text": "deploy approved", "reactions": [] } ]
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

### `ping`
Keepalive. Daemon replies `pong`.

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
