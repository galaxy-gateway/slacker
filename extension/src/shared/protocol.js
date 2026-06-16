// Shared WebSocket message-type constants between the extension and the Rust daemon.
// Mirror of docs/ws-protocol.md and server/src/protocol.rs. Keep all three in sync.
//
// Loaded as a classic script in both contexts: via manifest content_scripts, and via
// importScripts() in the (classic) service worker. Defines self.SLACKER_PROTOCOL.

const SLACKER_PROTOCOL = {
  // wire-contract version; must match PROTOCOL_VERSION in server/src/protocol.rs (#46)
  // v2 (#9): adds command / command_result relay frames
  // v3 (#57): adds the data_action governance frame
  // v4 (#58): adds query_stored / stored_result for the backed-up indicator
  // v5 (#65): adds query_thread_state / thread_state
  // v6 (#69): adds query_stats / stats
  // v6 (additive, no bump): thread frames may carry source: "threads_page" — the daemon
  // auto-subscribes threads ingested from the aggregated Threads view
  // v7 (#89): adds query_queued / resolve_queued / queued_list for the approval queue
  // v8 (#93): hello carries a required token; the daemon closes unauthenticated connections (4001)
  // v9 (#115): adds query_data_stats / data_stats for the per-channel storage breakdown
  VERSION: 9,

  // extension -> daemon
  HELLO: "hello",
  COMMAND_RESULT: "command_result",
  MESSAGE: "message",
  THREAD: "thread",
  REACTION: "reaction",
  SET_RULES: "set_rules",
  SET_WRITE_CONFIG: "set_write_config",
  DATA_ACTION: "data_action",
  QUERY_STORED: "query_stored",
  QUERY_THREAD_STATE: "query_thread_state",
  QUERY_STATS: "query_stats",
  QUERY_DATA_STATS: "query_data_stats",
  QUERY_QUEUED: "query_queued",
  RESOLVE_QUEUED: "resolve_queued",
  PING: "ping",

  // daemon -> extension
  ACK: "ack",
  ALERT: "alert",
  PONG: "pong",
  COMMAND: "command",
  STORED_RESULT: "stored_result",
  THREAD_STATE: "thread_state",
  STATS: "stats",
  DATA_STATS: "data_stats",
  QUEUED_LIST: "queued_list",

  // default daemon endpoint
  WS_URL: "ws://127.0.0.1:8765",
};

// Expose as a global for both content scripts and the service worker (importScripts).
if (typeof globalThis !== "undefined") {
  globalThis.SLACKER_PROTOCOL = SLACKER_PROTOCOL;
}
