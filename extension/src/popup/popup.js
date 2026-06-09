// Popup: show connection status and manage alert rules (persisted + pushed to the daemon).

const statusEl = document.getElementById("status");
const queuedEl = document.getElementById("queued");
const listEl = document.getElementById("rule-list");
const form = document.getElementById("rule-form");
const kindEl = document.getElementById("rule-kind");
const patternEl = document.getElementById("rule-pattern");

let rules = [];

const warnSelectors = document.getElementById("warn-selectors");
const warnProtocol = document.getElementById("warn-protocol");
const warnUiHealth = document.getElementById("warn-uihealth");
const warnUiHealthList = document.getElementById("warn-uihealth-list");
const warnUiHealthDismiss = document.getElementById("warn-uihealth-dismiss");

// UI-health (selector-miss) warnings live here in the Status tab rather than the in-page status
// line. A miss is shown only while its count exceeds the count recorded when it was last dismissed,
// so Ignore hides current warnings but they resurface if the selector misses again (per-session).
function visibleUiHealth(ui, ignored) {
  return Object.keys(ui || {}).filter((k) => (ui[k].count || 0) > ((ignored || {})[k] || 0));
}
function renderUiHealth(ui, ignored) {
  const keys = visibleUiHealth(ui, ignored);
  warnUiHealth.hidden = keys.length === 0;
  warnUiHealthList.innerHTML = "";
  keys.forEach((k) => {
    const div = document.createElement("div");
    div.textContent = `⚠ UI selector missing: ${k} (${ui[k].selector || "?"})`;
    warnUiHealthList.appendChild(div);
  });
}
warnUiHealthDismiss.addEventListener("click", () => {
  chrome.storage.local.get(["slackerUiHealth", "slackerUiHealthIgnored"], (r) => {
    const ui = r.slackerUiHealth || {};
    const ignored = r.slackerUiHealthIgnored || {};
    Object.keys(ui).forEach((k) => (ignored[k] = ui[k].count || 0));
    chrome.storage.local.set({ slackerUiHealthIgnored: ignored }, refreshStatus);
  });
});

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

function refreshStatus() {
  chrome.runtime.sendMessage({ cmd: "getStatus" }, (res) => {
    if (!res) return;
    statusEl.textContent = res.status;
    statusEl.className = "status " + res.status;
    queuedEl.textContent = "queued: " + (res.queued ?? 0);
  });
  chrome.storage.local.get(
    ["slackerSelectorBroken", "slackerProtocolMismatch", "slackerUiHealth", "slackerUiHealthIgnored"],
    (r) => {
      warnSelectors.hidden = !r.slackerSelectorBroken;
      const pm = r.slackerProtocolMismatch;
      if (pm) {
        warnProtocol.hidden = false;
        warnProtocol.textContent = `⚠ Protocol mismatch: extension v${pm.extension}, daemon v${pm.daemon}. Update the stale side.`;
      } else {
        warnProtocol.hidden = true;
      }
      renderUiHealth(r.slackerUiHealth, r.slackerUiHealthIgnored);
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

// --- Write policy (#22) ---
const wEnabled = document.getElementById("w-enabled");
const wDryrun = document.getElementById("w-dryrun");
const wBroadcast = document.getElementById("w-broadcast");
const wSkipConfirm = document.getElementById("w-skipconfirm");
const wAllow = document.getElementById("w-allow");
const wRate = document.getElementById("w-rate");

function readWriteConfig() {
  return {
    enabled: wEnabled.checked,
    dry_run: wDryrun.checked,
    block_broadcast: wBroadcast.checked,
    skip_confirm: wSkipConfirm.checked,
    allowlist: wAllow.value
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean),
    rate_per_min: parseInt(wRate.value, 10) || 0,
  };
}

function pushWriteConfig() {
  const config = readWriteConfig();
  // Persist locally too: if the service worker was idle-killed the message may
  // land nowhere, but the checkbox state must still survive a popup reopen.
  chrome.storage.local.set({ slackerWriteConfig: config });
  chrome.runtime.sendMessage({ cmd: "setWriteConfig", config });
}

[wEnabled, wDryrun, wBroadcast, wSkipConfirm, wAllow, wRate].forEach((el) =>
  el.addEventListener("change", pushWriteConfig)
);

chrome.storage.local.get(["slackerWriteConfig"], (r) => {
  const c = r.slackerWriteConfig;
  if (!c) return;
  wEnabled.checked = !!c.enabled;
  wDryrun.checked = c.dry_run !== false;
  wBroadcast.checked = c.block_broadcast !== false;
  wSkipConfirm.checked = !!c.skip_confirm;
  wAllow.value = (c.allowlist || []).join(", ");
  wRate.value = c.rate_per_min ?? 10;
});

// --- Channel rotator (#47) ---
const rEnabled = document.getElementById("r-enabled");
const rWatchlist = document.getElementById("r-watchlist");
const rDwell = document.getElementById("r-dwell");
const rStatus = document.getElementById("r-status");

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
    },
    // Nudge the service worker to reconcile now so enable/disable/config changes take effect
    // immediately instead of on the next ~25s keepalive tick.
    () => chrome.runtime.sendMessage({ cmd: "rotatorChanged" }, () => void chrome.runtime.lastError)
  );
}

[rEnabled, rWatchlist, rDwell].forEach((el) => el.addEventListener("change", pushRotatorConfig));

chrome.storage.local.get(
  ["slackerRotatorEnabled", "slackerWatchlist", "slackerRotatorDwellMs"],
  (r) => {
    rEnabled.checked = !!r.slackerRotatorEnabled;
    rWatchlist.value = (r.slackerWatchlist || []).map((s) => s.channel_id).join("\n");
    rDwell.value = (r.slackerRotatorDwellMs || 8000) / 1000;
  }
);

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

// --- Data management (#57): mute / purge stored channels ---
const dmList = document.getElementById("dm-list");

function dataAction(action, args) {
  chrome.runtime.sendMessage({ cmd: "dataAction", action, args }, () => void chrome.runtime.lastError);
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

function refreshDataMgmt() {
  chrome.storage.local.get(["slackerSeenChannels"], (r) => {
    const map = r.slackerSeenChannels || {};
    const chans = Object.values(map).sort((a, b) => (b.seen || 0) - (a.seen || 0));
    dmList.innerHTML = "";
    if (!chans.length) {
      const li = document.createElement("li");
      li.className = "muted";
      li.textContent = "no channels seen yet";
      dmList.appendChild(li);
      return;
    }
    chans.forEach((c) => {
      const li = document.createElement("li");
      const name = document.createElement("span");
      name.className = "dm-name";
      name.textContent = c.name || c.id;
      li.appendChild(name);
      li.appendChild(
        mkBtn("mute", () => dataAction("set_mute", { scope: "channel", channel_id: c.id, muted: true }))
      );
      li.appendChild(
        mkBtn("unmute", () => dataAction("set_mute", { scope: "channel", channel_id: c.id, muted: false }))
      );
      li.appendChild(
        mkBtn(
          "purge",
          () => {
            if (window.confirm("Delete ALL stored data for " + (c.name || c.id) + "? This cannot be undone.")) {
              dataAction("forget", { scope: "channel", channel_id: c.id });
            }
          },
          "danger"
        )
      );
      dmList.appendChild(li);
    });
  });
}

refreshStatus();
refreshBackfill();
refreshRotator();
refreshDataMgmt();
setInterval(() => {
  refreshStatus();
  refreshBackfill();
  refreshRotator();
  refreshDataMgmt();
}, 1000);
