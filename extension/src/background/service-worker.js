// Single WebSocket hub to the Rust daemon. MV3 service workers are killed after ~30s idle,
// so we (a) reconnect with exponential backoff, (b) queue outbound messages while down, and
// (c) use chrome.alarms to wake the worker and keep the socket warm.
//
// Classic service worker: pull shared constants via importScripts.
importScripts("../shared/protocol.js");
const P = self.SLACKER_PROTOCOL;

let ws = null;
let backoff = 1000; // ms, grows to a cap
const MAX_BACKOFF = 30000;
const queue = []; // outbound payloads buffered while disconnected
let rules = []; // alert rules, mirrored from chrome.storage
let writeConfig = null; // write-as-user policy, mirrored from chrome.storage

function isOpen() {
  return ws && ws.readyState === WebSocket.OPEN;
}

function flush() {
  while (isOpen() && queue.length) {
    ws.send(JSON.stringify(queue.shift()));
  }
}

function enqueue(payload) {
  queue.push(payload);
  if (queue.length > 5000) queue.splice(0, queue.length - 5000); // bound memory
  flush();
}

function connect() {
  if (isOpen() || (ws && ws.readyState === WebSocket.CONNECTING)) return;
  try {
    ws = new WebSocket(P.WS_URL);
  } catch (e) {
    scheduleReconnect();
    return;
  }

  ws.onopen = () => {
    backoff = 1000;
    // Push current rules so the daemon evaluates alerts our way.
    enqueue({ type: P.SET_RULES, data: { rules } });
    // Re-push write policy: the daemon's copy resets across our restarts, so it
    // must be re-applied on every (re)connect or writes silently stay disabled.
    if (writeConfig) enqueue({ type: P.SET_WRITE_CONFIG, data: writeConfig });
    flush();
    setStatus("connected");
  };

  ws.onmessage = (ev) => {
    let msg;
    try {
      msg = JSON.parse(ev.data);
    } catch {
      return;
    }
    if (msg.type === P.ACK) {
      const dv = msg.data && msg.data.protocol_version;
      if (dv != null && dv !== P.VERSION) {
        console.warn(`Slacker protocol mismatch: extension v${P.VERSION}, daemon v${dv}`);
        chrome.storage.local.set({ slackerProtocolMismatch: { extension: P.VERSION, daemon: dv } });
      } else {
        chrome.storage.local.remove("slackerProtocolMismatch");
      }
    }
    if (msg.type === P.COMMAND) {
      handleCommand(msg.data || {});
    }
    if (msg.type === P.ALERT) {
      const a = msg.data || {};
      chrome.notifications.create({
        type: "basic",
        iconUrl: chrome.runtime.getURL("icons/icon48.png"),
        title: a.title || "Slack alert",
        message: a.summary || a.text || "A watched event fired.",
        priority: 2,
      });
    }
  };

  ws.onclose = () => {
    setStatus("disconnected");
    scheduleReconnect();
  };
  ws.onerror = () => {
    try {
      ws.close();
    } catch {}
  };
}

// Handle a daemon-issued command (#9). `ping` is answered here; everything else is forwarded to
// the active Slack tab's content script (which owns the DOM for scrape/write actions). Always
// replies with a command_result keyed by the same id.
async function handleCommand({ id, action, args }) {
  try {
    let data;
    if (action === "ping") {
      data = { pong: true, ts: Date.now(), version: P.VERSION };
    } else {
      data = await forwardToSlackTab(action, args);
    }
    enqueue({ type: P.COMMAND_RESULT, data: { id, ok: true, data } });
  } catch (e) {
    enqueue({ type: P.COMMAND_RESULT, data: { id, ok: false, error: String(e && e.message ? e.message : e) } });
  }
}

function forwardToSlackTab(action, args) {
  return new Promise((resolve, reject) => {
    chrome.tabs.query({ url: ["https://app.slack.com/*", "https://*.slack.com/*"] }, (tabs) => {
      if (!tabs || !tabs.length) return reject(new Error("no Slack tab open"));
      chrome.tabs.sendMessage(tabs[0].id, { cmd: "command", action, args }, (resp) => {
        if (chrome.runtime.lastError) return reject(new Error(chrome.runtime.lastError.message));
        if (resp && resp.ok) resolve(resp.data);
        else reject(new Error((resp && resp.error) || "command not handled by content script"));
      });
    });
  });
}

function scheduleReconnect() {
  setTimeout(connect, backoff);
  backoff = Math.min(backoff * 2, MAX_BACKOFF);
}

function setStatus(state) {
  chrome.storage.local.set({ slackerStatus: state, slackerStatusAt: Date.now() });
}

// Messages from content scripts -> forward to daemon.
chrome.runtime.onMessage.addListener((payload, _sender, sendResponse) => {
  if (payload && payload.type) {
    enqueue(payload);
  }
  // Popup can request current status / update rules.
  if (payload && payload.cmd === "getStatus") {
    chrome.storage.local.get(["slackerStatus"], (r) => {
      sendResponse({ status: r.slackerStatus || "disconnected", queued: queue.length });
    });
    return true; // async response
  }
  if (payload && payload.cmd === "setRules") {
    rules = payload.rules || [];
    chrome.storage.local.set({ slackerRules: rules });
    enqueue({ type: P.SET_RULES, data: { rules } });
  }
  if (payload && payload.cmd === "setWriteConfig") {
    writeConfig = payload.config;
    chrome.storage.local.set({ slackerWriteConfig: payload.config });
    enqueue({ type: P.SET_WRITE_CONFIG, data: payload.config });
  }
  if (payload && payload.cmd === "selectorHealth") {
    const broken = payload.state === "broken";
    chrome.storage.local.set({ slackerSelectorBroken: broken });
    chrome.action.setBadgeText({ text: broken ? "!" : "" });
    chrome.action.setBadgeBackgroundColor({ color: "#e01e5a" });
  }
  return false;
});

// Keepalive: fire every 25s to wake the worker and ensure the socket is up.
chrome.alarms.create("slacker-keepalive", { periodInMinutes: 0.4167 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name !== "slacker-keepalive") return;
  if (!isOpen()) connect();
  else
    try {
      ws.send(JSON.stringify({ type: P.PING }));
    } catch {}
});

// Load persisted rules + write policy then connect on startup/install.
chrome.storage.local.get(["slackerRules", "slackerWriteConfig"], (r) => {
  rules = r.slackerRules || [];
  writeConfig = r.slackerWriteConfig || null;
  connect();
});
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
