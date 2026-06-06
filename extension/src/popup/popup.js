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

function refreshStatus() {
  chrome.runtime.sendMessage({ cmd: "getStatus" }, (res) => {
    if (!res) return;
    statusEl.textContent = res.status;
    statusEl.className = "status " + res.status;
    queuedEl.textContent = "queued: " + (res.queued ?? 0);
  });
  chrome.storage.local.get(
    ["slackerSelectorBroken", "slackerProtocolMismatch"],
    (r) => {
      warnSelectors.hidden = !r.slackerSelectorBroken;
      const pm = r.slackerProtocolMismatch;
      if (pm) {
        warnProtocol.hidden = false;
        warnProtocol.textContent = `⚠ Protocol mismatch: extension v${pm.extension}, daemon v${pm.daemon}. Update the stale side.`;
      } else {
        warnProtocol.hidden = true;
      }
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

function sendToActiveTab(cmd) {
  chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    if (tabs[0]) chrome.tabs.sendMessage(tabs[0].id, { cmd });
  });
}

backfillStart.addEventListener("click", () => {
  chrome.storage.local.set({ slackerBackfill: { running: true, scrolls: 0, reason: "" } });
  sendToActiveTab("startBackfill");
});
backfillStop.addEventListener("click", () => sendToActiveTab("stopBackfill"));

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
const wAllow = document.getElementById("w-allow");
const wRate = document.getElementById("w-rate");

function readWriteConfig() {
  return {
    enabled: wEnabled.checked,
    dry_run: wDryrun.checked,
    block_broadcast: wBroadcast.checked,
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

[wEnabled, wDryrun, wBroadcast, wAllow, wRate].forEach((el) =>
  el.addEventListener("change", pushWriteConfig)
);

chrome.storage.local.get(["slackerWriteConfig"], (r) => {
  const c = r.slackerWriteConfig;
  if (!c) return;
  wEnabled.checked = !!c.enabled;
  wDryrun.checked = c.dry_run !== false;
  wBroadcast.checked = c.block_broadcast !== false;
  wAllow.value = (c.allowlist || []).join(", ");
  wRate.value = c.rate_per_min ?? 10;
});

refreshStatus();
refreshBackfill();
setInterval(() => {
  refreshStatus();
  refreshBackfill();
}, 1000);
