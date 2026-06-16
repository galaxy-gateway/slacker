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
let token = ""; // shared auth token (#93), mirrored from chrome.storage
let authFailed = false; // daemon rejected our token (close 4001) — stop reconnect-looping until reset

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
  // Bad token: do not hammer the daemon with reconnects (#93). Wait for a new token (setToken).
  if (authFailed) return;
  try {
    ws = new WebSocket(P.WS_URL);
  } catch (e) {
    scheduleReconnect();
    return;
  }

  ws.onopen = () => {
    backoff = 1000;
    // Authenticate first (#93): the daemon closes the connection unless the FIRST frame is a hello
    // carrying the valid token. Send it directly (not via the queue) so it precedes any frame that
    // was queued while we were disconnected.
    try {
      ws.send(JSON.stringify({ type: P.HELLO, data: { token, protocol_version: P.VERSION } }));
    } catch (e) {
      /* send failure surfaces via onclose */
    }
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
      // Authenticated: clear any stale auth-failed state.
      authFailed = false;
      chrome.storage.local.remove("slackerAuthFailed");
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
    if (msg.type === P.STORED_RESULT || msg.type === P.THREAD_STATE) {
      // Relay query replies to the Slack tabs for the in-page indicators (#58 / #65).
      const cmd = msg.type === P.STORED_RESULT ? "storedResult" : "threadState";
      chrome.tabs.query({ url: ["https://app.slack.com/*", "https://*.slack.com/*"] }, (tabs) => {
        (tabs || []).forEach((t) =>
          chrome.tabs.sendMessage(t.id, { cmd, data: msg.data }, () => void chrome.runtime.lastError)
        );
      });
    }
    if (msg.type === P.STATS) {
      // Store metrics for the bottom bar / popup (#69).
      chrome.storage.local.set({ slackerMetrics: msg.data });
    }
    if (msg.type === P.DATA_STATS) {
      // Per-channel storage breakdown for the Data management tab (#115). Keep a by-id map for
      // O(1) row lookup plus a workspace total; the popup re-renders via storage.onChanged.
      const channels = (msg.data && msg.data.channels) || [];
      const byId = {};
      const total = { channels: channels.length, messages: 0, threads: 0, files: 0, bytes: 0 };
      channels.forEach((c) => {
        byId[c.channel_id] = c;
        total.messages += c.messages || 0;
        total.threads += c.threads || 0;
        total.files += c.files || 0;
        total.bytes += c.bytes || 0;
      });
      chrome.storage.local.set({ slackerChannelStats: byId, slackerChannelStatsTotal: total });
    }
    if (msg.type === P.QUEUED_LIST) {
      // Approval queue (#89): persist for the popup; it re-renders via storage.onChanged.
      chrome.storage.local.set({ slackerQueuedWrites: msg.data });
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

  ws.onclose = (ev) => {
    // 4001 = daemon rejected our token (#93). Surface it as a Status issue and STOP reconnecting —
    // a tight reconnect loop on a bad token is pointless and noisy. Cleared when a new token is set.
    if (ev && ev.code === 4001) {
      authFailed = true;
      chrome.storage.local.set({ slackerAuthFailed: (ev.reason || "auth failed") });
      setStatus("disconnected");
      return;
    }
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
    } else if (action === "download_file") {
      // Fetch in the SW, NOT a content script: the extension origin + host_permissions for
      // *.slack.com send the user's Slack cookies and bypass page CORS to files.slack.com (#35).
      data = await downloadFileBytes(args || {});
    } else {
      data = await forwardToSlackTab(action, args);
    }
    enqueue({ type: P.COMMAND_RESULT, data: { id, ok: true, data } });
  } catch (e) {
    enqueue({ type: P.COMMAND_RESULT, data: { id, ok: false, error: String(e && e.message ? e.message : e) } });
  }
}

// Download a Slack file's bytes and return them base64-encoded (#35). Capped; rejects oversize
// before/after fetch. Runs in the service worker so the request carries Slack auth.
async function downloadFileBytes({ url, max_bytes }) {
  if (!url) throw new Error("download_file requires url");
  const max = max_bytes || 10 * 1024 * 1024;
  const resp = await fetch(url, { credentials: "include" });
  if (!resp.ok) throw new Error("fetch failed: HTTP " + resp.status);
  const declared = parseInt(resp.headers.get("content-length") || "0", 10);
  if (declared && declared > max) throw new Error(`file too large (${declared} > ${max} bytes)`);
  const buf = await resp.arrayBuffer();
  if (buf.byteLength > max) throw new Error(`file too large (${buf.byteLength} > ${max} bytes)`);
  // base64 in chunks so String.fromCharCode does not blow the argument limit on big files.
  const bytes = new Uint8Array(buf);
  let bin = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + CHUNK));
  }
  return {
    bytes_b64: btoa(bin),
    size: buf.byteLength,
    content_type: resp.headers.get("content-type") || "",
  };
}

// Send one command to one tab. Rejects with err.unreachable = true when the tab has no listener
// (stale content script / non-client slack.com page) so the caller can fall through to another
// tab; a real handler error from a live tab is final.
function trySendCommand(tabId, action, args) {
  return new Promise((resolve, reject) => {
    chrome.tabs.sendMessage(tabId, { cmd: "command", action, args }, (resp) => {
      if (chrome.runtime.lastError) {
        const e = new Error(chrome.runtime.lastError.message);
        e.unreachable = true;
        return reject(e);
      }
      if (resp && resp.ok) resolve(resp.data);
      else reject(new Error((resp && resp.error) || "command not handled by content script"));
    });
  });
}

// Candidate tabs for a relayed command, best first (#100). tabs.query returns creation order, not
// focus order — with a second Slack window, tabs[0] is often the wrong one. Rank: the designated
// background scraper tab first (the tab we already steer for automated scraping — keep on-demand
// scrapes/writes off the user's main view too), then the user-pinned rotator tab, then real client
// pages over other *.slack.com pages, then visible (active-in-window) tabs over hidden ones — Slack
// only renders visible tabs, so scrapes on a hidden tab return stale or empty DOM.
async function orderedSlackTabs() {
  const tabs = await querySlackTabs();
  const { slackerRotatorPinnedTabId, slackerScraperTabId } = await getLocal([
    "slackerRotatorPinnedTabId",
    "slackerScraperTabId",
  ]);
  const score = (t) =>
    (t.id === slackerScraperTabId ? 0 : 8) +
    (t.id === slackerRotatorPinnedTabId ? 0 : 4) +
    (/^https:\/\/app\.slack\.com\/client\//.test(t.url || "") ? 0 : 2) +
    (t.active ? 0 : 1);
  return tabs.sort((a, b) => score(a) - score(b));
}

// Forward a daemon command to the best reachable Slack tab (#100). Tries candidates in rank order
// and skips only UNREACHABLE tabs (no content-script listener) — a handler error from a live tab
// is returned as-is and never retried on another tab, so write actions cannot double-fire.
async function forwardToSlackTab(action, args) {
  const tabs = await orderedSlackTabs();
  if (!tabs.length) throw new Error("no Slack tab open");
  let lastErr = null;
  for (const t of tabs) {
    try {
      return await trySendCommand(t.id, action, args);
    } catch (e) {
      if (!e.unreachable) throw e;
      lastErr = e;
    }
  }
  throw new Error(
    "no reachable Slack tab (reload the Slack tab(s) so the content scripts load): " +
      (lastErr ? lastErr.message : "")
  );
}

function scheduleReconnect() {
  setTimeout(connect, backoff);
  backoff = Math.min(backoff * 2, MAX_BACKOFF);
}

function setStatus(state) {
  chrome.storage.local.set({ slackerStatus: state, slackerStatusAt: Date.now() }, updateBadge);
}

// Toolbar icon badge (#67): a health problem (broken scrape selector #40 or missing injected-UI
// anchor #64) shows ! on red and takes priority; otherwise a dot shows daemon connection —
// green = connected, grey = down.
function updateBadge() {
  chrome.storage.local.get(
    ["slackerStatus", "slackerSelectorBroken", "slackerUiBroken"],
    (r) => {
      if (r.slackerSelectorBroken || r.slackerUiBroken) {
        chrome.action.setBadgeText({ text: "!" });
        chrome.action.setBadgeBackgroundColor({ color: "#e01e5a" });
        return;
      }
      const connected = r.slackerStatus === "connected";
      chrome.action.setBadgeText({ text: "●" });
      chrome.action.setBadgeBackgroundColor({ color: connected ? "#2bac76" : "#9aa0a6" });
    }
  );
}

// Channels Slacker has seen (#57), for the popup data-management list. Kept in memory + mirrored to
// storage; only written when a new channel or name appears (not on every message).
let seenChannels = {};
chrome.storage.local.get(["slackerSeenChannels"], (r) => {
  seenChannels = r.slackerSeenChannels || {};
});
function recordSeenChannel(id, name) {
  if (!id) return;
  const prev = seenChannels[id];
  const newName = name || (prev && prev.name) || "";
  if (prev && prev.name === newName) {
    prev.seen = Date.now();
    return; // nothing meaningful changed — skip the storage write
  }
  seenChannels[id] = { id, name: newName, seen: Date.now() };
  chrome.storage.local.set({ slackerSeenChannels: seenChannels });
}

// Threads Slacker has seen, for the popup data-management list — keyed `${channel_id}:${root_ts}`,
// titled by the root message's text so the list shows something readable instead of a raw ts.
// Bounded to the most recent 100 by last-seen.
let seenThreads = {};
chrome.storage.local.get(["slackerSeenThreads"], (r) => {
  seenThreads = r.slackerSeenThreads || {};
});
function recordSeenThread(d) {
  if (!d || !d.channel_id || !d.thread_ts) return;
  const key = `${d.channel_id}:${d.thread_ts}`;
  const root = (d.replies && d.replies[0] && d.replies[0].text) || "";
  const title = root.replace(/\s+/g, " ").trim().slice(0, 80);
  const prev = seenThreads[key];
  const name = d.channel_name || (prev && prev.channel_name) || "";
  if (prev && prev.title === title && prev.channel_name === name) {
    prev.seen = Date.now();
    return; // unchanged — skip the storage write
  }
  seenThreads[key] = {
    channel_id: d.channel_id,
    channel_name: name,
    root_ts: d.thread_ts,
    title: title || (prev && prev.title) || "",
    seen: Date.now(),
  };
  const keys = Object.keys(seenThreads);
  if (keys.length > 100) {
    keys.sort((a, b) => (seenThreads[a].seen || 0) - (seenThreads[b].seen || 0));
    keys.slice(0, keys.length - 100).forEach((k) => delete seenThreads[k]);
  }
  chrome.storage.local.set({ slackerSeenThreads: seenThreads });
}

// Messages from content scripts -> forward to daemon.
chrome.runtime.onMessage.addListener((payload, _sender, sendResponse) => {
  if (payload && payload.type) {
    if (payload.type === P.MESSAGE && payload.data) {
      recordSeenChannel(payload.data.channel_id, payload.data.channel_name);
    }
    if (payload.type === P.THREAD && payload.data) {
      // A channel may surface only via its threads (e.g. the Threads page) — record both.
      recordSeenChannel(payload.data.channel_id, payload.data.channel_name);
      recordSeenThread(payload.data);
    }
    enqueue(payload);
  }
  // Popup data-management action (#57): mute / exclude / forget, sent to the daemon as a frame.
  if (payload && payload.cmd === "dataAction") {
    enqueue({ type: P.DATA_ACTION, data: { action: payload.action, args: payload.args || {} } });
  }
  // Popup opened the Data tab (#115): pull a fresh per-channel storage breakdown now rather than
  // waiting up to one keepalive tick.
  if (payload && payload.cmd === "queryDataStats") {
    enqueue({ type: P.QUERY_DATA_STATS });
  }
  // Backed-up indicator (#58): a content script asks which visible ts are stored.
  if (payload && payload.cmd === "queryStored") {
    enqueue({ type: P.QUERY_STORED, data: { channel_id: payload.channel_id, ts: payload.ts || [] } });
  }
  // Inline-button state (#65): a content script asks a thread's governance flags.
  if (payload && payload.cmd === "queryThreadState") {
    enqueue({ type: P.QUERY_THREAD_STATE, data: { channel_id: payload.channel_id, thread_ts: payload.thread_ts } });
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
  // Auth token set/changed in the popup (#93): persist, clear any auth-failed state, and reconnect
  // so the new token is presented on a fresh hello.
  if (payload && payload.cmd === "setToken") {
    token = (payload.token || "").trim();
    chrome.storage.local.set({ slackerToken: token });
    authFailed = false;
    chrome.storage.local.remove("slackerAuthFailed");
    try {
      if (ws) ws.close();
    } catch (e) {
      /* ignore */
    }
    connect();
  }
  // Approval queue (#89): popup asks for / resolves queued writes. Resolution is HUMAN-only —
  // these frames originate from popup clicks, never from any agent-reachable path.
  if (payload && payload.cmd === "queryQueued") {
    enqueue({ type: P.QUERY_QUEUED });
  }
  if (payload && payload.cmd === "resolveQueued") {
    enqueue({
      type: P.RESOLVE_QUEUED,
      data: { id: payload.id, approve: !!payload.approve, reason: payload.reason || "" },
    });
  }
  if (payload && payload.cmd === "rotatorChanged") {
    designateScraperTab(); // a pin change can move the scraper tab
    rotateTick(); // reconcile immediately on popup config change (don't wait for keepalive)
  }
  // A freshly-loaded content script asks for its tab role so scraping is gated correctly without
  // waiting up to one keepalive tick (#tab-roles).
  if (payload && payload.cmd === "requestTabRole") {
    designateScraperTab();
  }
  if (payload && payload.cmd === "selectorHealth") {
    chrome.storage.local.set({ slackerSelectorBroken: payload.state === "broken" }, updateBadge);
  }
  // UI health bus (#64): any injected element that lost its selector flips the same badge — but
  // only for misses the user has not dismissed (count must exceed the ignored count; see popup.js).
  if (payload && payload.cmd === "uiHealth") {
    recomputeUiBroken();
  }
  return false;
});

// Recompute slackerUiBroken from health vs the per-component ignored counts, then refresh the badge.
function recomputeUiBroken() {
  chrome.storage.local.get(["slackerUiHealth", "slackerUiHealthIgnored"], (r) => {
    const ui = r.slackerUiHealth || {};
    const ig = r.slackerUiHealthIgnored || {};
    const visible = Object.keys(ui).some((k) => (ui[k].count || 0) > (ig[k] || 0));
    chrome.storage.local.set({ slackerUiBroken: visible }, updateBadge);
  });
}
// Dismissing in the popup writes slackerUiHealthIgnored; recompute the badge live so it clears.
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && ("slackerUiHealthIgnored" in changes || "slackerUiHealth" in changes)) {
    recomputeUiBroken();
  }
});

// --- Channel/thread rotator (#47) ---
// Drive ONE dedicated background Slack tab through the watch-list, one stop per keepalive tick.
// All state lives in chrome.storage so a service-worker death mid-cycle resumes cleanly. Config is
// read fresh each tick (no in-memory mirror) for the same reason.
const getLocal = (keys) => new Promise((r) => chrome.storage.local.get(keys, r));
const setLocal = (obj) => new Promise((r) => chrome.storage.local.set(obj, r));
const querySlackTabs = () =>
  new Promise((r) =>
    chrome.tabs.query({ url: ["https://app.slack.com/*", "https://*.slack.com/*"] }, (t) => r(t || []))
  );
const focusedTabId = () =>
  new Promise((r) =>
    chrome.tabs.query({ active: true, lastFocusedWindow: true }, (t) => r(t && t[0] ? t[0].id : null))
  );

// Choose the tab the rotator drives. If the user pinned one (popup "Pin this tab"), drive exactly
// that — no focus guessing. Otherwise auto-pick a Slack tab that is NOT the user's focused tab, so
// we never hijack their live navigation. Returns {tab:null,...} (skip) when there is nothing safe.
async function pickScraperTab() {
  const tabs = await querySlackTabs();
  if (!tabs.length) return { tab: null, reason: "no-slack-tab" };
  const { slackerRotatorPinnedTabId, slackerFocusedTabId, slackerRotatorAllowForeground } =
    await getLocal([
      "slackerRotatorPinnedTabId",
      "slackerFocusedTabId",
      "slackerRotatorAllowForeground",
    ]);
  // User-pinned tab wins, as long as it still exists.
  if (slackerRotatorPinnedTabId != null) {
    const pinned = tabs.find((t) => t.id === slackerRotatorPinnedTabId);
    if (pinned) return { tab: pinned, pinned: true };
    return { tab: null, reason: "pinned-tab-closed" };
  }
  // Auto-pick: exclude the event-tracked focused tab (reliable; the query alone is flaky when a
  // non-browser window like DevTools holds focus).
  const focused = slackerFocusedTabId != null ? slackerFocusedTabId : await focusedTabId();
  const candidates = tabs.filter((t) => t.id !== focused);
  if (!candidates.length) {
    // Only the tab the user is actively using is open. By default we refuse to auto-navigate it
    // (that is exactly the disruption we avoid). The user can opt in (popup) to fall back to the
    // foreground tab when there is no other choice — they accept that the rotator will navigate the
    // tab they are reading. Surfaced with a hard warning in the status bar.
    if (slackerRotatorAllowForeground) {
      const fg = tabs.find((t) => t.id === focused) || tabs[0];
      return { tab: fg, foreground: true };
    }
    return { tab: null, reason: "only-focused-tab" };
  }
  // Prefer a tab that is the active (foreground) tab of its window — Slack only renders a visible
  // tab, so a hidden background tab cannot be scraped. (active:true in a non-focused window = visible
  // but not the user's tab — ideal.)
  const visible = candidates.find((t) => t.active);
  return { tab: visible || candidates[0], count: candidates.length, hidden: !visible };
}

// Designate which Slack tab the rotator auto-navigates, and tell every Slack tab its role
// (#tab-roles). Passive scraping happens in ALL tabs (scraper.js captures whatever the user views);
// only *automatic navigation* is confined to a single background tab so it never disrupts the tab
// the user is reading. pickScraperTab honours a user-pinned tab, else an auto-picked non-focused
// tab, else (opt-in) the foreground tab as a last resort. We push the role to each tab (the SW
// knows tab ids; content scripts do not know their own) so statuspill.js can label tabs and warn
// when the rotator is driving — or cannot drive — the active tab. The designated tab id is also
// kept in storage so on-demand scrapes/writes (orderedSlackTabs) prefer it over the user's view.
async function designateScraperTab() {
  const tabs = await querySlackTabs();
  const cfg = await getLocal(["slackerRotatorEnabled", "slackerWatchlist", "slackerFocusedTabId"]);
  const rotating = !!cfg.slackerRotatorEnabled && (cfg.slackerWatchlist || []).length > 0;
  const pick = await pickScraperTab();
  const id = pick.tab ? pick.tab.id : null;
  await setLocal({ slackerScraperTabId: id });
  const sendRole = (tabId, role, note) =>
    chrome.tabs.sendMessage(tabId, { cmd: "tabRole", role, note: note || null }, () =>
      void chrome.runtime.lastError
    );
  tabs.forEach((t) => {
    // When the rotator is off, no tab is auto-driven — every tab is a normal passive-scraping tab.
    if (!rotating) return sendRole(t.id, "main", "rotator-off");
    if (id != null && t.id === id) {
      if (pick.foreground) return sendRole(t.id, "rotation-fg", "foreground"); // driving the active tab (opt-in)
      const note = pick.pinned ? "pinned" : pick.hidden ? "auto-hidden" : "auto";
      return sendRole(t.id, "rotation", note);
    }
    // Rotator on but nothing safe to drive: warn on the user's focused tab so it is actionable.
    if (id == null && t.id === cfg.slackerFocusedTabId) {
      return sendRole(t.id, "main", pick.reason || "no-rotation-tab");
    }
    // Rotator on and driving a background tab elsewhere: this is a primary tab the rotator leaves
    // alone. Positively label it so the user knows it is safe to use (absence of a pill is
    // ambiguous). Distinct from the id==null no-drive case above.
    if (id != null) {
      return sendRole(t.id, "main", "rotation-tab-exists");
    }
    sendRole(t.id, "main");
  });
  return id;
}

// Tell a tab to stop its rotation loop (no-op if it has no rotator / loop). Swallow lastError for
// tabs without the content script.
function stopRotation(tabId) {
  chrome.tabs.sendMessage(tabId, { cmd: "stopRotation" }, () => void chrome.runtime.lastError);
}

// Reconcile the rotation loop with current config. The loop itself lives in the content script
// (rotator.js) and advances stops back-to-back; the service worker's job each keepalive tick is
// only to (a) pick the driver tab and push fresh config to it, and (b) stop the loop on every other
// Slack tab so exactly one drives. This decouples rotation cadence from the 25s keepalive — the old
// design ran a single stop per tick, leaving a long connected-idle gap between channels.
async function rotateTick() {
  const cfg = await getLocal([
    "slackerRotatorEnabled",
    "slackerWatchlist",
    "slackerRotatorDwellMs",
  ]);
  const tabs = await querySlackTabs();
  const list = cfg.slackerWatchlist || [];
  if (!cfg.slackerRotatorEnabled || !list.length) {
    tabs.forEach((t) => stopRotation(t.id)); // disabled or empty — halt any running loop
    return;
  }
  const { tab, reason } = await pickScraperTab();
  if (!tab) {
    tabs.forEach((t) => stopRotation(t.id)); // nothing safe to drive — don't leave a loop orphaned
    // Surface why nothing is rotating instead of silently skipping.
    const name =
      reason === "no-slack-tab"
        ? "no Slack tab open"
        : reason === "pinned-tab-closed"
          ? "pinned rotator tab was closed — pin another in the popup"
          : "open a 2nd Slack tab (or pin one) — rotator skips the tab you're focused on";
    await setLocal({ slackerRotatorLast: { phase: "no-background-tab", name } });
    return;
  }
  const config = { watchlist: list, dwellMs: cfg.slackerRotatorDwellMs || 8000 };
  tabs.forEach((t) => {
    if (t.id !== tab.id) {
      stopRotation(t.id); // only the driver loops
      return;
    }
    chrome.tabs.sendMessage(t.id, { cmd: "startRotation", config }, () => {
      // If the content script is not in this tab (not reloaded after an extension update, common
      // in Edge), the message is dropped — surface it instead of leaving the status on cycling.
      if (chrome.runtime.lastError) {
        setLocal({
          slackerRotatorLast: {
            phase: "tab-unreachable",
            name: "reload the rotation Slack tab",
          },
        });
      }
    });
  });
}

// Keepalive: fire every 25s to wake the worker and ensure the socket is up.
chrome.alarms.create("slacker-keepalive", { periodInMinutes: 0.4167 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name !== "slacker-keepalive") return;
  if (!isOpen()) connect();
  else
    try {
      ws.send(JSON.stringify({ type: P.PING }));
      ws.send(JSON.stringify({ type: P.QUERY_STATS })); // refresh metrics for the bar (#69)
      ws.send(JSON.stringify({ type: P.QUERY_DATA_STATS })); // per-channel storage breakdown (#115)
      ws.send(JSON.stringify({ type: P.QUERY_QUEUED })); // refresh approval queue + badge (#89)
    } catch {}
  designateScraperTab(); // keep the scraper-tab designation + role labels current
  rotateTick(); // fire-and-forget; no-op unless the rotator is enabled
});

// Track the user's focused tab so the rotator never drives it (#47). Event-based, because the
// active+lastFocusedWindow query is unreliable when a non-browser window (DevTools) holds focus.
// The rotator navigates the background tab WITHOUT activating it, so these never record it. A focus
// change can move the auto-picked scraper tab (it excludes the focused tab), so re-designate.
chrome.tabs.onActivated.addListener((info) => {
  chrome.storage.local.set({ slackerFocusedTabId: info.tabId }, designateScraperTab);
});
chrome.windows.onFocusChanged.addListener((winId) => {
  if (winId < 0) return; // all windows lost focus
  chrome.tabs.query({ active: true, windowId: winId }, (t) => {
    if (t && t[0]) chrome.storage.local.set({ slackerFocusedTabId: t[0].id }, designateScraperTab);
  });
});
// A closed tab may be the scraper tab — re-designate so a remaining tab takes over.
chrome.tabs.onRemoved.addListener(() => designateScraperTab());

// Load persisted rules + write policy + auth token then connect on startup/install.
chrome.storage.local.get(["slackerRules", "slackerWriteConfig", "slackerToken"], (r) => {
  rules = r.slackerRules || [];
  writeConfig = r.slackerWriteConfig || null;
  token = r.slackerToken || "";
  connect();
});
updateBadge(); // reflect last-known state immediately on (re)start
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
