// In-page status pill (Phase 7). A small, read-only overlay so you can see what Slacker is doing
// without opening the popup — connection + current activity (scraping / rotating / backfilling) +
// the selector-health warning. Rendered in a Shadow DOM so Slack's CSS can't touch it, and it only
// READS chrome.storage — it never touches Slack's DOM. Click to minimize to a dot.

(function () {
  if (window.__slackerPill) return; // guard against double injection
  window.__slackerPill = true;

  const host = document.createElement("div");
  host.style.cssText =
    "position:fixed;z-index:2147483647;bottom:12px;left:12px;pointer-events:auto;";
  const root = host.attachShadow({ mode: "open" });
  root.innerHTML =
    "<style>" +
    ".pill{font:12px/1.4 -apple-system,BlinkMacSystemFont,system-ui,sans-serif;background:#1d1c1d;" +
    "color:#fff;border-radius:14px;padding:6px 10px;display:flex;align-items:center;gap:7px;" +
    "box-shadow:0 2px 8px rgba(0,0,0,.35);cursor:pointer;opacity:.9;user-select:none;max-width:300px;}" +
    ".dot{width:8px;height:8px;border-radius:50%;background:#9aa;flex:none;}" +
    ".dot.on{background:#2bac76;}.dot.off{background:#e01e5a;}.dot.warn{background:#ecb22e;}" +
    ".txt{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;}" +
    ".min{padding:7px;}.min .txt{display:none;}" +
    "</style>" +
    '<div class="pill" id="p"><span class="dot" id="d"></span><span class="txt" id="t">Slacker</span></div>';
  (document.body || document.documentElement).appendChild(host);

  const pill = root.getElementById("p");
  const dot = root.getElementById("d");
  const txt = root.getElementById("t");

  let minimized = false;
  pill.addEventListener("click", () => {
    minimized = !minimized;
    pill.classList.toggle("min", minimized);
  });

  function render(s) {
    const connected = s.slackerStatus === "connected";
    const broken = !!s.slackerSelectorBroken;
    const b = s.slackerBackfill;
    const r = s.slackerRotatorLast;

    let activity;
    if (broken) {
      activity = "⚠ selectors may be broken";
    } else if (b && b.running) {
      activity = b.reason && b.reason.indexOf("thread") === 0 ? b.reason : b.reason || "backfilling";
    } else if (s.slackerRotatorEnabled && r && r.phase && r.phase !== "done") {
      activity = (r.phase + (r.name ? ": " + r.name : "")).trim();
    } else if (!connected) {
      activity = "daemon offline";
    } else {
      activity = "idle";
    }

    dot.className = "dot " + (broken ? "warn" : connected ? "on" : "off");
    txt.textContent = "Slacker — " + activity;
    pill.title = txt.textContent;
  }

  const KEYS = [
    "slackerStatus",
    "slackerBackfill",
    "slackerRotatorLast",
    "slackerRotatorEnabled",
    "slackerSelectorBroken",
  ];
  chrome.storage.local.get(KEYS, render);
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && KEYS.some((k) => k in changes)) {
      chrome.storage.local.get(KEYS, render);
    }
  });
})();
