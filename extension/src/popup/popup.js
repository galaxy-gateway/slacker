// Popup: show connection status and manage alert rules (persisted + pushed to the daemon).

// Embedded mode (#68): when loaded as the in-page panel iframe (?embed=1), the host status bar
// already shows the name + connection, so hide the redundant header. The browser-action popup has
// no status bar, so it keeps the header.
if (new URLSearchParams(location.search).has("embed")) {
  document.body.classList.add("embed");
}

const statusEl = document.getElementById("status");
const listEl = document.getElementById("rule-list");
const form = document.getElementById("rule-form");
const kindEl = document.getElementById("rule-kind");
const patternEl = document.getElementById("rule-pattern");

let rules = [];

const issuesEl = document.getElementById("issues");
const issuesDismissAll = document.getElementById("issues-dismiss-all");

// Unified issues list (#72): selector breakage, protocol mismatch, and per-component UI-health
// misses render as one structured list in the Status tab. A UI-health miss shows only while its
// count exceeds the count recorded when last dismissed, so dismissing hides it until it recurs.
function visibleUiHealth(ui, ignored) {
  return Object.keys(ui || {}).filter((k) => (ui[k].count || 0) > ((ignored || {})[k] || 0));
}
function relTime(ms) {
  if (!ms) return "";
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (s < 60) return s + "s";
  if (s < 3600) return Math.round(s / 60) + "m";
  return Math.round(s / 3600) + "h";
}
function dismissUiHealth(component) {
  chrome.storage.local.get(["slackerUiHealth", "slackerUiHealthIgnored"], (r) => {
    const ui = r.slackerUiHealth || {};
    const ignored = r.slackerUiHealthIgnored || {};
    const keys = component ? [component] : Object.keys(ui);
    keys.forEach((k) => (ignored[k] = (ui[k] || {}).count || 0));
    chrome.storage.local.set({ slackerUiHealthIgnored: ignored }, refreshStatus);
  });
}
function makeIssue({ cls, type, name, detail, meta, copyText, onDismiss }) {
  const el = document.createElement("div");
  el.className = "issue " + cls;
  const head = document.createElement("div");
  head.className = "issue-head";
  head.innerHTML =
    `<span class="issue-type">${type}</span><span class="issue-name"></span>` +
    `<span class="issue-meta">${meta || ""}</span>`;
  head.querySelector(".issue-name").textContent = name;
  el.appendChild(head);
  if (detail) {
    const d = document.createElement("div");
    d.className = "issue-sel";
    d.textContent = detail;
    el.appendChild(d);
  }
  const actions = document.createElement("div");
  actions.className = "issue-actions";
  if (copyText) {
    const c = document.createElement("button");
    c.type = "button";
    c.textContent = "copy";
    c.addEventListener("click", () => navigator.clipboard.writeText(copyText).catch(() => {}));
    actions.appendChild(c);
  }
  if (onDismiss) {
    const x = document.createElement("button");
    x.type = "button";
    x.textContent = "✕";
    x.title = "Ignore for session";
    x.addEventListener("click", onDismiss);
    actions.appendChild(x);
  }
  if (actions.childElementCount) el.appendChild(actions);
  return el;
}
function renderIssues(r) {
  issuesEl.innerHTML = "";
  let uiCount = 0;
  if (r.slackerSelectorBroken) {
    issuesEl.appendChild(
      makeIssue({
        cls: "selector",
        type: "SELECTOR",
        name: "scraping may be broken",
        detail: "A Slack UI update likely broke scraping — see docs/troubleshooting.md (edit content/selectors.js).",
      })
    );
  }
  const pm = r.slackerProtocolMismatch;
  if (pm) {
    issuesEl.appendChild(
      makeIssue({
        cls: "protocol",
        type: "PROTOCOL",
        name: `ext v${pm.extension} ≠ daemon v${pm.daemon}`,
        detail: "Restart or update the stale side.",
      })
    );
  }
  const ui = r.slackerUiHealth || {};
  visibleUiHealth(ui, r.slackerUiHealthIgnored).forEach((k) => {
    uiCount++;
    const m = ui[k];
    issuesEl.appendChild(
      makeIssue({
        cls: "selector",
        type: "SELECTOR",
        name: k,
        detail: m.selector || "",
        meta: `×${m.count || 1} · ${relTime(m.at)}`,
        copyText: `${k}: ${m.selector || "?"} (×${m.count || 1})`,
        onDismiss: () => dismissUiHealth(k),
      })
    );
  });
  issuesDismissAll.hidden = uiCount < 2;
}
issuesDismissAll.addEventListener("click", () => dismissUiHealth(null));

// Rail badges (#74): glanceable per-tab state. Visual only — driven by the 1s status poll.
const railWrite = document.getElementById("rail-write");
const railRotator = document.getElementById("rail-rotator");
const railAlerts = document.getElementById("rail-alerts");
const railCapture = document.getElementById("rail-capture");
function setBadge(el, cls, text) {
  if (!cls) {
    el.hidden = true;
    return;
  }
  el.hidden = false;
  el.className = "badge " + cls;
  el.textContent = text || "";
}
function updateRailBadges() {
  chrome.storage.local.get(["slackerWriteConfig", "slackerRotatorEnabled", "slackerBackfill"], (r) => {
    const w = r.slackerWriteConfig || {};
    // Write: red dot = live (no dry-run), amber dot = enabled + dry-run, hidden = read-only.
    if (!w.enabled) setBadge(railWrite, null);
    else if (w.dry_run === false) setBadge(railWrite, "dot is-danger");
    else setBadge(railWrite, "dot is-warn");
    setBadge(railRotator, r.slackerRotatorEnabled ? "is-on" : null, "▶");
    setBadge(railCapture, r.slackerBackfill && r.slackerBackfill.running ? "is-on" : null, "▶");
    setBadge(railAlerts, rules.length ? "is-count" : null, String(rules.length));
  });
}

// Vertical-tab navigation (#68): show one mode's section at a time; remember the last tab.
function activateTab(tab) {
  document.querySelectorAll("section[data-tab]").forEach((s) => (s.hidden = s.dataset.tab !== tab));
  document.querySelectorAll(".rail button").forEach((b) => b.classList.toggle("active", b.dataset.tab === tab));
  chrome.storage.local.set({ slackerActiveTab: tab });
}
document.querySelectorAll(".rail button").forEach((b) =>
  b.addEventListener("click", () => activateTab(b.dataset.tab))
);
chrome.storage.local.get(["slackerActiveTab"], (r) => activateTab(r.slackerActiveTab || "status"));

// Pipeline health grid (#73).
const firstRunEl = document.getElementById("first-run");
const healthEl = document.getElementById("health");
const hExt = document.getElementById("h-ext");
const hExtDot = document.getElementById("h-ext-dot");
const hDaemon = document.getElementById("h-daemon");
const hDaemonDot = document.getElementById("h-daemon-dot");
const hIngest = document.getElementById("h-ingest");
const hIngestDot = document.getElementById("h-ingest-dot");
const hQueued = document.getElementById("h-queued");
const hQueuedDot = document.getElementById("h-queued-dot");
const hDb = document.getElementById("h-db");

function fmtN(n) {
  n = n || 0;
  return n >= 1000 ? (n / 1000).toFixed(n >= 10000 ? 0 : 1) + "k" : String(n);
}
function fmtBytes(b) {
  b = b || 0;
  if (b >= 1e9) return (b / 1e9).toFixed(1) + "GB";
  if (b >= 1e6) return (b / 1e6).toFixed(1) + "MB";
  if (b >= 1e3) return (b / 1e3).toFixed(0) + "KB";
  return b + "B";
}
function setDot(el, cls) {
  el.className = "hdot" + (cls ? " " + cls : "");
}
function ago(sec) {
  if (sec < 60) return sec + "s ago";
  if (sec < 3600) return Math.round(sec / 60) + "m ago";
  if (sec < 86400) return Math.round(sec / 3600) + "h ago";
  return Math.round(sec / 86400) + "d ago";
}

function renderHealth(res, metrics) {
  const connected = res.status === "connected";
  const m = metrics || {};
  const msgs = m.messages || 0;

  // First-run takes over the whole tab when nothing has been ingested and the daemon is down.
  const firstRun = !connected && msgs === 0;
  firstRunEl.hidden = !firstRun;
  healthEl.hidden = firstRun;
  if (firstRun) return;

  hExt.textContent = "connected";
  setDot(hExtDot, "is-on");
  hDaemon.textContent = connected ? "connected" : "offline — start with make serve";
  setDot(hDaemonDot, connected ? "is-on" : "is-off");

  // Last-ingest recency: green <60s, amber <5m (possible SW sleep), red >5m while connected.
  // Guard against an implausible epoch (0, a tiny value, or a future time): older DBs can hold rows
  // with a bogus ingested_at, which would otherwise render as nonsense like "494895h ago". Treat
  // anything before 2020 or in the future as unknown; a real ingest refreshes MAX(ingested_at).
  const EPOCH_FLOOR = 1577836800; // 2020-01-01 UTC
  const nowSec = Math.floor(Date.now() / 1000);
  const ts = m.last_ingest_ts || 0;
  if (!ts || ts < EPOCH_FLOOR || ts > nowSec + 86400) {
    hIngest.textContent = "—";
    setDot(hIngestDot, "");
  } else {
    const sec = Math.max(0, nowSec - ts);
    hIngest.textContent = `${ago(sec)} (${fmtN(msgs)} msgs)`;
    setDot(hIngestDot, !connected ? "" : sec < 60 ? "is-on" : sec < 300 ? "is-warn" : "is-off");
  }

  const q = res.queued ?? 0;
  hQueued.textContent = String(q);
  setDot(hQueuedDot, q > 0 ? "is-warn" : "is-on");

  hDb.textContent = [
    `${fmtN(msgs)} messages`,
    `${fmtN(m.channels)} channels`,
    fmtBytes(m.db_bytes),
    `${fmtN(m.alerts)} alerts`,
    `${fmtN(m.watched)} watched`,
  ].join(" · ");
}

function refreshStatus() {
  chrome.runtime.sendMessage({ cmd: "getStatus" }, (res) => {
    if (!res) return;
    statusEl.textContent = res.status;
    statusEl.className = "status " + res.status;
    chrome.storage.local.get(["slackerMetrics"], (m) => renderHealth(res, m.slackerMetrics));
  });
  chrome.storage.local.get(
    ["slackerSelectorBroken", "slackerProtocolMismatch", "slackerUiHealth", "slackerUiHealthIgnored"],
    (r) => {
      renderIssues(r);
      updateRailBadges(r);
    }
  );
}

function renderRules() {
  listEl.innerHTML = "";
  rules.forEach((r, i) => {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.innerHTML = `<span class="kind">${r.kind}</span>${r.pattern || "(any)"}`;
    const del = document.createElement("button");
    del.textContent = "×";
    del.onclick = () => {
      rules.splice(i, 1);
      saveRules();
    };
    li.appendChild(span);
    li.appendChild(del);
    listEl.appendChild(li);
  });
  updateRailBadges();
}

function saveRules() {
  chrome.storage.local.set({ slackerRules: rules });
  chrome.runtime.sendMessage({ cmd: "setRules", rules });
  renderRules();
}

form.addEventListener("submit", (e) => {
  e.preventDefault();
  rules.push({
    kind: kindEl.value,
    pattern: patternEl.value.trim(),
    enabled: true,
  });
  patternEl.value = "";
  saveRules();
});

chrome.storage.local.get(["slackerRules"], (r) => {
  rules = r.slackerRules || [];
  renderRules();
});

// --- Backfill (#42): drive the active Slack tab's content script ---
const backfillStart = document.getElementById("backfill-start");
const backfillStop = document.getElementById("backfill-stop");
const backfillStatus = document.getElementById("backfill-status");

const backfillThreads = document.getElementById("backfill-threads");

function sendToSlackTab(cmd, onMissing, extra) {
  // Target the focused tab, but only if it's actually a Slack page — otherwise the message goes
  // to a tab with no content script (or no listener) and is dropped silently.
  chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    const tab = tabs[0];
    if (!tab || !/^https:\/\/[^/]*\.slack\.com\//.test(tab.url || "")) {
      if (onMissing) onMissing();
      return;
    }
    chrome.tabs.sendMessage(tab.id, Object.assign({ cmd }, extra || {}), () => {
      // Content script not present/ready on this tab: report rather than hang.
      if (chrome.runtime.lastError && onMissing) onMissing();
    });
  });
}

backfillStart.addEventListener("click", () => {
  chrome.storage.local.set({ slackerBackfill: { running: true, scrolls: 0, reason: "starting" } });
  sendToSlackTab(
    "startBackfill",
    () =>
      chrome.storage.local.set({
        slackerBackfill: { running: false, done: true, scrolls: 0, reason: "open and focus a Slack channel tab first" },
      }),
    { withThreads: backfillThreads.checked }
  );
});
backfillStop.addEventListener("click", () => sendToSlackTab("stopBackfill"));

function refreshBackfill() {
  chrome.storage.local.get(["slackerBackfill"], (r) => {
    const b = r.slackerBackfill;
    if (!b) {
      backfillStatus.textContent = "";
      backfillStop.hidden = true;
      backfillStart.hidden = false;
      return;
    }
    backfillStop.hidden = !b.running;
    backfillStart.hidden = !!b.running;
    if (b.running) {
      backfillStatus.textContent = `scrolling… ${b.scrolls} batches (oldest ts ${b.topTs || "?"})`;
    } else if (b.done) {
      backfillStatus.textContent = `done: ${b.reason} (${b.scrolls} batches)`;
    }
  });
}

// --- Threads-page backfill: sweep the aggregated Threads view ---
const tbackfillStart = document.getElementById("tbackfill-start");
const tbackfillStop = document.getElementById("tbackfill-stop");
const tbackfillStatus = document.getElementById("tbackfill-status");

tbackfillStart.addEventListener("click", () => {
  chrome.storage.local.set({
    slackerThreadsBackfill: { running: true, scrolls: 0, threads: 0, reason: "starting" },
  });
  sendToSlackTab("startThreadsBackfill", () =>
    chrome.storage.local.set({
      slackerThreadsBackfill: {
        running: false,
        done: true,
        scrolls: 0,
        threads: 0,
        reason: "open and focus a Slack tab first",
      },
    })
  );
});
tbackfillStop.addEventListener("click", () => sendToSlackTab("stopThreadsBackfill"));

function refreshThreadsBackfill() {
  chrome.storage.local.get(["slackerThreadsBackfill"], (r) => {
    const b = r.slackerThreadsBackfill;
    if (!b) {
      tbackfillStatus.textContent = "";
      tbackfillStop.hidden = true;
      tbackfillStart.hidden = false;
      return;
    }
    tbackfillStop.hidden = !b.running;
    tbackfillStart.hidden = !!b.running;
    if (b.running) {
      tbackfillStatus.textContent = `sweeping… ${b.threads || 0} threads (${b.scrolls} batches)`;
    } else if (b.done) {
      tbackfillStatus.textContent = `done: ${b.reason} (${b.threads || 0} threads)`;
    }
  });
}

// --- Write policy (#22) ---
const wEnabled = document.getElementById("w-enabled");
const wDryrun = document.getElementById("w-dryrun");
const wBroadcast = document.getElementById("w-broadcast");
const wMode = document.getElementById("w-mode");
const wAllow = document.getElementById("w-allow");
const wRate = document.getElementById("w-rate");
const wPolicy = document.getElementById("w-policy");
const wPolicyState = document.getElementById("w-policy-state");
const wPolicyDetail = document.getElementById("w-policy-detail");

// Per-tool policy inputs (#90).
const TOOL_NAMES = ["add_reaction", "mark_read", "reply_in_thread", "send_message"];
function toolEl(name, kind) { return document.getElementById("tp-" + name + "-" + kind); }

// Effective-policy strip (#71): states what happens if an agent calls send_message right now.
function renderWritePolicy() {
  const c = readWriteConfig();
  let mode, label;
  if (!c.enabled) {
    mode = "off";
    label = "Read-only";
  } else if (c.dry_run) {
    mode = "dryrun";
    label = "Enabled · dry-run (won't send)";
  } else {
    mode = "live";
    label =
      c.mode === "auto" ? "LIVE writes · auto (no human step)" :
      c.mode === "queue" ? "LIVE writes · queued for approval" :
      "LIVE writes";
  }
  wPolicy.className = "policy " + mode;
  wPolicyState.textContent = label;
  if (!c.enabled) {
    wPolicyDetail.textContent = "Agents cannot send. Enable writes to allow.";
    return;
  }
  const parts = [
    "allowed: " + (c.allowlist.length ? c.allowlist.join(", ") : "all channels"),
    "limit " + (c.rate_per_min || 0) + "/min",
    c.block_broadcast ? "@broadcast blocked" : "@broadcast ALLOWED",
    c.dry_run ? "dry-run" :
      c.mode === "auto" ? "auto-send" :
      c.mode === "queue" ? "approval queue" :
      "confirm required",
  ];
  // Append per-tool override summary when any override exists (#90).
  if (c.tools && Object.keys(c.tools).length) {
    const overrides = Object.entries(c.tools).map(([t, v]) => {
      const ch = (v.allowlist && v.allowlist.length) ? "→" + v.allowlist.join(",") : "";
      return t + " " + (v.mode || "inherit") + ch;
    });
    parts.push("overrides: " + overrides.join(", "));
  }
  wPolicyDetail.textContent = parts.join(" · ");
}

function readWriteConfig() {
  // Per-tool overrides (#90): omit entry entirely when mode is inherit AND allowlist is blank.
  // A blank allowlist input means inherit — never emit allowlist:[] (which the daemon reads as
  // any-channel override). Non-blank = that tool's own channel list.
  const tools = {};
  for (const name of TOOL_NAMES) {
    const modeVal = toolEl(name, "mode").value;   // "" = inherit
    const allowRaw = toolEl(name, "allow").value.trim();
    if (!modeVal && !allowRaw) continue;           // fully inherited — omit
    const entry = {};
    if (modeVal) entry.mode = modeVal;
    if (allowRaw) {
      entry.allowlist = allowRaw.split(",").map((s) => s.trim()).filter(Boolean);
    }
    tools[name] = entry;
  }
  return {
    enabled: wEnabled.checked,
    dry_run: wDryrun.checked,
    block_broadcast: wBroadcast.checked,
    mode: wMode.value, // confirm | queue | auto (#89)
    skip_confirm: wMode.value === "auto", // legacy mirror for older daemons
    allowlist: wAllow.value
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean),
    rate_per_min: parseInt(wRate.value, 10) || 0,
    tools: Object.keys(tools).length ? tools : undefined,
  };
}

function pushWriteConfig() {
  const config = readWriteConfig();
  // Persist locally too: if the service worker was idle-killed the message may
  // land nowhere, but the checkbox state must still survive a popup reopen.
  chrome.storage.local.set({ slackerWriteConfig: config });
  chrome.runtime.sendMessage({ cmd: "setWriteConfig", config });
  renderWritePolicy();
  updateRailBadges();
}

// Wire global + per-tool inputs to pushWriteConfig on change (#90).
const toolInputs = TOOL_NAMES.flatMap((n) => [toolEl(n, "mode"), toolEl(n, "allow")]);
[wEnabled, wDryrun, wBroadcast, wMode, wAllow, wRate, ...toolInputs].forEach((el) =>
  el.addEventListener("change", pushWriteConfig)
);

chrome.storage.local.get(["slackerWriteConfig"], (r) => {
  const c = r.slackerWriteConfig;
  if (!c) return;
  wEnabled.checked = !!c.enabled;
  wDryrun.checked = c.dry_run !== false;
  wBroadcast.checked = c.block_broadcast !== false;
  // Mode (#89), deriving from the legacy skip_confirm flag for configs saved before it existed.
  wMode.value = ["confirm", "queue", "auto"].includes(c.mode)
    ? c.mode
    : c.skip_confirm ? "auto" : "confirm";
  wAllow.value = (c.allowlist || []).join(", ");
  wRate.value = c.rate_per_min ?? 10;
  // Populate per-tool overrides (#90).
  const tools = c.tools || {};
  for (const name of TOOL_NAMES) {
    const t = tools[name] || {};
    toolEl(name, "mode").value = t.mode || "";
    toolEl(name, "allow").value = (t.allowlist && t.allowlist.length) ? t.allowlist.join(", ") : "";
  }
  renderWritePolicy();
});
renderWritePolicy();

// --- Approval queue (#89) ---
// Renders from slackerQueuedWrites (set by the service worker on queued_list frames). Approving
// or rejecting sends resolve_queued via the SW; the daemon answers with the refreshed queue, so
// the list always re-renders from daemon truth, never optimistic local state.
const qList = document.getElementById("q-list");
const qEmpty = document.getElementById("q-empty");
const qApproveAll = document.getElementById("q-approve-all");

function ago(epoch) {
  const s = Math.max(0, Math.floor(Date.now() / 1000) - epoch);
  if (s < 60) return s + "s ago";
  if (s < 3600) return Math.floor(s / 60) + "m ago";
  return Math.floor(s / 3600) + "h ago";
}

function resolveQueued(id, approve) {
  chrome.runtime.sendMessage({ cmd: "resolveQueued", id, approve });
}

function renderQueue(q) {
  const items = (q && q.items) || [];
  qList.textContent = "";
  qEmpty.hidden = items.length > 0;
  qApproveAll.hidden = items.length < 2;
  items.forEach((it) => {
    const li = document.createElement("li");
    li.className = "q-item";
    const meta = document.createElement("div");
    meta.className = "muted";
    meta.textContent =
      (it.agent || "unnamed agent") + " · " + it.action + " · #" + it.channel + " · " + ago(it.created_at);
    const text = document.createElement("div");
    text.className = "q-text";
    text.textContent = it.text || "(no text)";
    const row = document.createElement("div");
    row.className = "row";
    const ok = document.createElement("button");
    ok.textContent = "Approve";
    ok.addEventListener("click", () => resolveQueued(it.id, true));
    const no = document.createElement("button");
    no.textContent = "Reject";
    no.addEventListener("click", () => resolveQueued(it.id, false));
    row.append(ok, no);
    li.append(meta, text, row);
    qList.append(li);
  });
}

qApproveAll.addEventListener("click", () => {
  chrome.storage.local.get(["slackerQueuedWrites"], (r) => {
    ((r.slackerQueuedWrites && r.slackerQueuedWrites.items) || []).forEach((it) =>
      resolveQueued(it.id, true)
    );
  });
});

chrome.storage.local.get(["slackerQueuedWrites"], (r) => renderQueue(r.slackerQueuedWrites));
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && changes.slackerQueuedWrites) {
    renderQueue(changes.slackerQueuedWrites.newValue);
  }
});
// Ask for a fresh queue every time the popup opens.
chrome.runtime.sendMessage({ cmd: "queryQueued" });

// --- Channel rotator (#47) ---
const rEnabled = document.getElementById("r-enabled");
const rWatchlist = document.getElementById("r-watchlist");
const rDwell = document.getElementById("r-dwell");
const rFg = document.getElementById("r-fg");
const rFgWarn = document.getElementById("r-fg-warn");
const rStatus = document.getElementById("r-status");
const rWarn = document.getElementById("r-warn");
const rCount = document.getElementById("r-count");
const rCadence = document.getElementById("r-cadence");

// Rotator polish (#77): warning is amber/ACTIVE only when enabled (muted info when off); show the
// parsed channel count and a computed coverage cadence.
function renderRotatorInfo() {
  const n = parseWatchlist(rWatchlist.value).length;
  const dwell = parseInt(rDwell.value, 10) || 8;
  rCount.hidden = n === 0;
  rCount.textContent = n + (n === 1 ? " channel" : " channels");
  if (rEnabled.checked) {
    rWarn.className = "warn warn-amber";
    rWarn.textContent =
      "⚠ ACTIVE: cycles a background Slack tab through these channels, marking them read in Slack.";
  } else {
    rWarn.className = "muted";
    rWarn.textContent = "Cycling marks channels read in Slack. Off by default.";
  }
  rCadence.textContent =
    n && dwell
      ? `cycles ${n} ${n === 1 ? "channel" : "channels"} every ~${n * dwell}s · ~${Math.round(3600 / dwell)}/hr`
      : "";
  // Foreground-fallback consequence text: amber/ACTIVE only when the option is on.
  if (rFg.checked) {
    rFgWarn.className = "warn warn-amber";
    rFgWarn.textContent =
      "⚠ Slacker will navigate the tab you are using when no other Slack tab is open — channels switch under you and get marked read. Open a 2nd tab to avoid this.";
  } else {
    rFgWarn.className = "muted";
    rFgWarn.textContent = "Off: rotation pauses when only your active tab is open (it is never hijacked).";
  }
}

function parseWatchlist(text) {
  // One channel id or name per line. Ids (C…/G…/D…) keep their own name; names store as-is.
  return text
    .split("\n")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((tok) => ({ channel_id: tok, name: tok }));
}

function pushRotatorConfig() {
  chrome.storage.local.set(
    {
      slackerRotatorEnabled: rEnabled.checked,
      slackerWatchlist: parseWatchlist(rWatchlist.value),
      slackerRotatorDwellMs: (parseInt(rDwell.value, 10) || 8) * 1000,
      slackerRotatorAllowForeground: rFg.checked,
    },
    // Nudge the service worker to reconcile now so enable/disable/config changes take effect
    // immediately instead of on the next ~25s keepalive tick.
    () => chrome.runtime.sendMessage({ cmd: "rotatorChanged" }, () => void chrome.runtime.lastError)
  );
}

[rEnabled, rWatchlist, rDwell, rFg].forEach((el) => {
  el.addEventListener("change", () => {
    pushRotatorConfig();
    renderRotatorInfo();
  });
  el.addEventListener("input", renderRotatorInfo);
});

chrome.storage.local.get(
  ["slackerRotatorEnabled", "slackerWatchlist", "slackerRotatorDwellMs", "slackerRotatorAllowForeground"],
  (r) => {
    rEnabled.checked = !!r.slackerRotatorEnabled;
    rWatchlist.value = (r.slackerWatchlist || []).map((s) => s.channel_id).join("\n");
    rDwell.value = (r.slackerRotatorDwellMs || 8000) / 1000;
    rFg.checked = !!r.slackerRotatorAllowForeground;
    renderRotatorInfo();
  }
);
renderRotatorInfo();

// Pin the current Slack tab as the dedicated rotation tab (no focus guessing).
const rPin = document.getElementById("r-pin");
const rUnpin = document.getElementById("r-unpin");
rPin.addEventListener("click", () => {
  chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    const tab = tabs[0];
    if (!tab || !/^https:\/\/[^/]*\.slack\.com\//.test(tab.url || "")) {
      rStatus.textContent = "open this popup from a Slack tab to pin it";
      return;
    }
    chrome.storage.local.set({ slackerRotatorPinnedTabId: tab.id });
  });
});
rUnpin.addEventListener("click", () => chrome.storage.local.remove("slackerRotatorPinnedTabId"));

function refreshRotator() {
  chrome.storage.local.get(
    ["slackerRotatorLast", "slackerRotatorEnabled", "slackerRotatorPinnedTabId"],
    (r) => {
      const pinned = r.slackerRotatorPinnedTabId != null;
      rUnpin.hidden = !pinned;
      rPin.textContent = pinned ? "Re-pin to this tab" : "Pin this tab for rotation";
      if (!r.slackerRotatorEnabled) {
        rStatus.textContent = pinned ? "idle (tab pinned)" : "idle";
        return;
      }
      const last = r.slackerRotatorLast;
      const base = last ? `${last.phase}: ${last.name}` : "cycling…";
      rStatus.textContent = pinned ? `${base} (pinned tab)` : base;
    }
  );
}

// --- Data management (#57): mute / purge stored channels / DMs / threads ---
const dmChannels = document.getElementById("dm-channels");
const dmDms = document.getElementById("dm-dms");
const dmThreads = document.getElementById("dm-threads");
const dmEmpty = document.getElementById("dm-empty");
const dmTotal = document.getElementById("dm-total");

function dataAction(action, args) {
  chrome.runtime.sendMessage({ cmd: "dataAction", action, args }, () => void chrome.runtime.lastError);
}

// Quick link: open an /archives/ permalink in a Slack tab (focused; created if none). Slack web
// routes archives URLs into the client — a channel id opens the channel, a message permalink with
// thread_ts opens the thread pane. Avoid the pinned rotator tab so a click never hijacks the
// background driver.
function openInSlack(archivesPath) {
  const url = "https://app.slack.com/archives/" + archivesPath;
  chrome.storage.local.get(["slackerRotatorPinnedTabId"], (r) => {
    chrome.tabs.query({ url: ["https://app.slack.com/*", "https://*.slack.com/*"] }, (tabs) => {
      const t =
        (tabs || []).find((x) => x.id !== r.slackerRotatorPinnedTabId) || null;
      if (t) {
        chrome.tabs.update(t.id, { url, active: true });
        chrome.windows.update(t.windowId, { focused: true });
      } else {
        chrome.tabs.create({ url });
      }
    });
  });
}

// --- Watched-thread auto re-scrape ---
const rsEnabled = document.getElementById("rs-enabled");
const rsMins = document.getElementById("rs-mins");
function pushRescrape() {
  const cfg = { enabled: rsEnabled.checked, interval_secs: (parseInt(rsMins.value, 10) || 5) * 60 };
  chrome.storage.local.set({ slackerRescrapeConfig: cfg });
  dataAction("set_rescrape", cfg);
}
[rsEnabled, rsMins].forEach((el) => el.addEventListener("change", pushRescrape));
chrome.storage.local.get(["slackerRescrapeConfig"], (r) => {
  const c = r.slackerRescrapeConfig;
  if (!c) return;
  rsEnabled.checked = !!c.enabled;
  rsMins.value = Math.max(1, Math.round((c.interval_secs || 300) / 60));
});

function mkBtn(text, onClick, cls) {
  const b = document.createElement("button");
  b.textContent = text;
  if (cls) b.className = cls;
  b.addEventListener("click", onClick);
  return b;
}

// One list row: optional ↗ quick link, a (possibly two-line) label, then action buttons.
function dmRow({ link, title, sub, buttons }) {
  const li = document.createElement("li");
  if (link) li.appendChild(mkBtn("↗", () => openInSlack(link), "dm-open"));
  const name = document.createElement("span");
  name.className = "dm-name";
  const t = document.createElement("div");
  t.className = "dm-title";
  t.textContent = title;
  t.title = title;
  name.appendChild(t);
  if (sub) {
    const s = document.createElement("div");
    s.className = "dm-sub";
    s.textContent = sub;
    name.appendChild(s);
  }
  li.appendChild(name);
  (buttons || []).forEach((b) => li.appendChild(b));
  return li;
}

// Build the per-channel stats sub line (#115) from the daemon's storage breakdown, or null when
// stats have not arrived yet (the daemon may not be connected, or it is the first keepalive tick).
function statsSub(st) {
  if (!st) return null;
  return (
    fmtN(st.messages) + " msgs · " +
    fmtN(st.threads) + " threads · " +
    fmtN(st.users) + " users · " +
    fmtN(st.files) + " files · ~" +
    fmtBytes(st.bytes)
  );
}

function channelRow(c, stats) {
  return dmRow({
    link: c.id,
    title: c.name || c.id,
    sub: statsSub(stats && stats[c.id]),
    buttons: [
      mkBtn("mute", () => dataAction("set_mute", { scope: "channel", channel_id: c.id, muted: true })),
      mkBtn("unmute", () => dataAction("set_mute", { scope: "channel", channel_id: c.id, muted: false })),
      mkBtn(
        "purge",
        () => {
          if (window.confirm("Delete ALL stored data for " + (c.name || c.id) + "? This cannot be undone.")) {
            dataAction("forget", { scope: "channel", channel_id: c.id });
          }
        },
        "danger"
      ),
    ],
  });
}

function threadRow(t, channelNames) {
  const title = t.title || "(thread " + t.root_ts + ")";
  const chan = t.channel_name || channelNames[t.channel_id] || t.channel_id;
  const targs = { scope: "thread", channel_id: t.channel_id, id: t.root_ts };
  return dmRow({
    // A message permalink with thread_ts opens the thread pane in the client.
    link: t.channel_id + "/p" + t.root_ts.replace(".", "") + "?thread_ts=" + t.root_ts + "&cid=" + t.channel_id,
    title,
    sub: "in " + chan,
    buttons: [
      mkBtn("mute", () => dataAction("set_mute", Object.assign({ muted: true }, targs))),
      mkBtn("unmute", () => dataAction("set_mute", Object.assign({ muted: false }, targs))),
      mkBtn(
        "purge",
        () => {
          if (window.confirm("Delete this stored thread (" + title.slice(0, 40) + ")? This cannot be undone.")) {
            dataAction("forget", targs);
          }
        },
        "danger"
      ),
    ],
  });
}

function fillGroup(ul, rows) {
  ul.innerHTML = "";
  rows.forEach((r) => ul.appendChild(r));
  const h = document.getElementById(ul.id.replace("dm-", "dm-h-"));
  if (h) h.hidden = !rows.length;
  ul.hidden = !rows.length;
}

// Workspace storage total (#115), shown above the channel list so the user sees the aggregate
// before purging anything.
function renderDataTotal(total) {
  if (!dmTotal) return;
  if (!total || !total.channels) {
    dmTotal.hidden = true;
    return;
  }
  dmTotal.hidden = false;
  dmTotal.textContent =
    "Total stored: " +
    fmtN(total.messages) + " msgs · " +
    fmtN(total.threads) + " threads · " +
    fmtN(total.files) + " files · ~" +
    fmtBytes(total.bytes) +
    " across " + total.channels + " channels";
}

function refreshDataMgmt() {
  // Ask the daemon for a fresh per-channel breakdown (#115); it lands in slackerChannelStats and the
  // next refresh tick renders it. Cheap query; the SW no-ops it when the socket is down.
  chrome.runtime.sendMessage({ cmd: "queryDataStats" }, () => void chrome.runtime.lastError);
  chrome.storage.local.get(
    ["slackerSeenChannels", "slackerSeenThreads", "slackerChannelStats", "slackerChannelStatsTotal"],
    (r) => {
      const stats = r.slackerChannelStats || {};
      const bySeen = (a, b) => (b.seen || 0) - (a.seen || 0);
      const chans = Object.values(r.slackerSeenChannels || {}).sort(bySeen);
      const threads = Object.values(r.slackerSeenThreads || {}).sort(bySeen);
      const channelNames = {};
      chans.forEach((c) => {
        if (c.name) channelNames[c.id] = c.name;
      });
      renderDataTotal(r.slackerChannelStatsTotal);
      // DM ids are D-prefixed; C (public/private) and G (legacy group) are channels.
      fillGroup(dmChannels, chans.filter((c) => !/^D/.test(c.id)).map((c) => channelRow(c, stats)));
      fillGroup(dmDms, chans.filter((c) => /^D/.test(c.id)).map((c) => channelRow(c, stats)));
      fillGroup(dmThreads, threads.map((t) => threadRow(t, channelNames)));
      dmEmpty.hidden = !!(chans.length || threads.length);
    }
  );
}

// --- Auth token (#93) ---
const authToken = document.getElementById("auth-token");
const authSave = document.getElementById("auth-save");
const authShow = document.getElementById("auth-show");
const authWarn = document.getElementById("auth-warn");

authSave.addEventListener("click", () => {
  const t = (authToken.value || "").trim();
  chrome.runtime.sendMessage({ cmd: "setToken", token: t }, () => void chrome.runtime.lastError);
});
authShow.addEventListener("click", () => {
  const showing = authToken.type === "text";
  authToken.type = showing ? "password" : "text";
  authShow.textContent = showing ? "Show" : "Hide";
});

function refreshAuth() {
  chrome.storage.local.get(["slackerToken", "slackerAuthFailed"], (r) => {
    // Only overwrite the field when the user is not mid-edit.
    if (document.activeElement !== authToken) authToken.value = r.slackerToken || "";
    if (r.slackerAuthFailed) {
      authWarn.hidden = false;
      authWarn.className = "warn warn-amber";
      authWarn.textContent =
        "⚠ Daemon rejected the token (" + r.slackerAuthFailed + "). Paste the current token and save.";
    } else if (!r.slackerToken) {
      authWarn.hidden = false;
      authWarn.className = "warn";
      authWarn.textContent = "No token set — the daemon will refuse the connection until you save one.";
    } else {
      authWarn.hidden = true;
    }
  });
}

refreshStatus();
refreshBackfill();
refreshThreadsBackfill();
refreshRotator();
refreshDataMgmt();
refreshAuth();
setInterval(() => {
  refreshStatus();
  refreshBackfill();
  refreshThreadsBackfill();
  refreshRotator();
  refreshDataMgmt();
  refreshAuth();
}, 1000);
