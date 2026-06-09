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
  VERSION: 4,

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
  PING: "ping",

  // daemon -> extension
  ACK: "ack",
  ALERT: "alert",
  PONG: "pong",
  COMMAND: "command",
  STORED_RESULT: "stored_result",

  // default daemon endpoint
  WS_URL: "ws://127.0.0.1:8765",
};

// Expose as a global for both content scripts and the service worker (importScripts).
if (typeof globalThis !== "undefined") {
  globalThis.SLACKER_PROTOCOL = SLACKER_PROTOCOL;
}
