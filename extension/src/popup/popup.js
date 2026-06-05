// Popup: show connection status and manage alert rules (persisted + pushed to the daemon).

const statusEl = document.getElementById("status");
const queuedEl = document.getElementById("queued");
const listEl = document.getElementById("rule-list");
const form = document.getElementById("rule-form");
const kindEl = document.getElementById("rule-kind");
const patternEl = document.getElementById("rule-pattern");

let rules = [];

function refreshStatus() {
  chrome.runtime.sendMessage({ cmd: "getStatus" }, (res) => {
    if (!res) return;
    statusEl.textContent = res.status;
    statusEl.className = "status " + res.status;
    queuedEl.textContent = "queued: " + (res.queued ?? 0);
  });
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

refreshStatus();
setInterval(refreshStatus, 1500);
