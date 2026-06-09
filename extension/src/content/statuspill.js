// In-page status bar (Phase 7). A full-width, read-only bar pinned to the very bottom of every
// Slack page the extension runs on (focused or background), so what Slacker is doing is always
// visible without the popup — connection + current activity + selector-health. Rendered in a Shadow
// DOM so Slack's CSS can't touch it, and it only READS chrome.storage — it never touches Slack's
// DOM. Click ▾ to minimize to a small corner handle; the choice persists across pages.

(function () {
  if (window.__slackerPill) return; // guard against double injection
  window.__slackerPill = true;

  const host = document.createElement("div");
  host.style.cssText = "position:fixed;z-index:2147483647;inset:auto 0 0 0;pointer-events:none;";
  const root = host.attachShadow({ mode: "open" });
  root.innerHTML =
    "<style>" +
    ".bar{pointer-events:auto;box-sizing:border-box;width:100%;" +
    "font:12px/1.4 -apple-system,BlinkMacSystemFont,system-ui,sans-serif;background:#1d1c1d;" +
    "color:#fff;padding:5px 14px;display:flex;align-items:center;gap:8px;" +
    "box-shadow:0 -1px 6px rgba(0,0,0,.3);opacity:.96;}" +
    ".dot{width:8px;height:8px;border-radius:50%;background:#9aa;flex:none;}" +
    ".dot.on{background:#2bac76;}.dot.off{background:#e01e5a;}.dot.warn{background:#ecb22e;}" +
    ".name{font-weight:600;flex:none;}" +
    ".txt{flex:1;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;opacity:.92;}" +
    ".x{pointer-events:auto;flex:none;cursor:pointer;opacity:.6;padding:0 4px;}" +
    ".x:hover{opacity:1;}" +
    ".handle{pointer-events:auto;position:fixed;left:10px;bottom:10px;width:22px;height:22px;" +
    "border-radius:50%;background:#1d1c1d;box-shadow:0 1px 4px rgba(0,0,0,.4);cursor:pointer;" +
    "display:flex;align-items:center;justify-content:center;}" +
    ".panel{pointer-events:auto;position:fixed;left:12px;bottom:34px;width:360px;height:min(72vh,540px);" +
    "background:#fff;border:1px solid #cfcfcf;border-radius:8px 8px 0 0;overflow:hidden;" +
    "box-shadow:0 6px 24px rgba(0,0,0,.32);}" +
    ".panel iframe{width:100%;height:100%;border:0;display:block;}" +
    ".hidden{display:none;}" +
    "</style>" +
    '<div class="panel hidden" id="panel"></div>' +
    '<div class="bar" id="bar">' +
    '<span class="dot" id="d"></span><span class="name">Slacker</span>' +
    '<span class="txt" id="t"></span>' +
    '<span class="x" id="g" title="controls">⚙</span>' +
    '<span class="x" id="x" title="minimize">▾</span></div>' +
    '<div class="handle hidden" id="h" title="Slacker"><span class="dot" id="d2"></span></div>';
  (document.body || document.documentElement).appendChild(host);

  const bar = root.getElementById("bar");
  const handle = root.getElementById("h");
  const dot = root.getElementById("d");
  const dot2 = root.getElementById("d2");
  const txt = root.getElementById("t");
  const panel = root.getElementById("panel");

  // Controls panel (#68): the popup, embedded as an iframe, expanded from the bar. Lazily created.
  root.getElementById("g").addEventListener("click", () => {
    chrome.storage.local.get(["slackerPanelOpen"], (r) =>
      chrome.storage.local.set({ slackerPanelOpen: !r.slackerPanelOpen })
    );
  });
  function renderPanel(open) {
    panel.classList.toggle("hidden", !open);
    if (open && !panel.firstChild) {
      const frame = document.createElement("iframe");
      frame.src = chrome.runtime.getURL("src/popup/popup.html");
      panel.appendChild(frame);
    }
  }

  // Reserve space so the bar never overlays content: shrink Slack's app root to 100vh minus the bar
  // height. Injected into the light DOM (it must affect Slack's layout). Released when minimized.
  const reserveStyle = document.createElement("style");
  reserveStyle.id = "slacker-reserve";
  (document.head || document.documentElement).appendChild(reserveStyle);
  // Slack's full-viewport app root, across builds. If content still overlaps, the right selector
  // for the outermost container needs adding here.
  const APP_ROOT = ".p-client_container, #client_body, .p-client, .p-workspace";
  function applyReserve(px) {
    if (px > 0 && globalThis.SlackerHealth) {
      // If the app-root selector matches nothing we can't reserve space — surface it (#64).
      if (document.querySelectorAll(APP_ROOT).length > 0) globalThis.SlackerHealth.ok("status-bar-reserve");
      else globalThis.SlackerHealth.miss("status-bar-reserve", APP_ROOT);
    }
    reserveStyle.textContent = px
      ? APP_ROOT + "{height:calc(100vh - " + px + "px) !important;max-height:calc(100vh - " + px + "px) !important;}"
      : "";
  }

  function setMinimized(min) {
    bar.classList.toggle("hidden", min);
    handle.classList.toggle("hidden", !min);
    // Measure after layout so a wrapped (taller) bar still reserves the right amount.
    applyReserve(min ? 0 : Math.ceil(bar.getBoundingClientRect().height) || 26);
  }
  // Keep the reserved space in sync with the bar's actual height (wrapping, window resize).
  if (window.ResizeObserver) {
    new ResizeObserver(() => {
      if (!bar.classList.contains("hidden")) {
        applyReserve(Math.ceil(bar.getBoundingClientRect().height) || 26);
      }
    }).observe(bar);
  }

  root.getElementById("x").addEventListener("click", () => {
    chrome.storage.local.set({ slackerPillMinimized: true });
  });
  handle.addEventListener("click", () => {
    chrome.storage.local.set({ slackerPillMinimized: false });
  });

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
  function metricsStr(m) {
    if (!m) return "connected · idle";
    const parts = [
      fmtN(m.messages) + " msgs",
      fmtN(m.channels) + " ch",
      fmtN(m.watched) + " watched",
    ];
    if (m.files) parts.push(fmtN(m.files_downloaded) + "/" + fmtN(m.files) + " files");
    if (m.alerts) parts.push(fmtN(m.alerts) + " alerts");
    parts.push(fmtBytes(m.db_bytes) + " db");
    return parts.join(" · ");
  }

  function render(s) {
    const connected = s.slackerStatus === "connected";
    const broken = !!s.slackerSelectorBroken;
    const b = s.slackerBackfill;
    const r = s.slackerRotatorLast;

    const ui = s.slackerUiHealth || {};
    const uiMiss = Object.keys(ui);

    let activity;
    if (broken) {
      activity = "⚠ selectors may be broken — see docs/troubleshooting.md";
    } else if (uiMiss.length) {
      activity = "⚠ UI selector missing: " + uiMiss.join(", ");
    } else if (b && b.running) {
      activity = b.reason && b.reason.indexOf("thread") === 0 ? b.reason : b.reason || "backfilling";
    } else if (s.slackerRotatorEnabled && r && r.phase && r.phase !== "done") {
      activity = (r.phase + (r.name ? ": " + r.name : "")).trim();
    } else if (!connected) {
      activity = "daemon offline (ws://127.0.0.1:8765) — start it with make serve";
    } else {
      activity = metricsStr(s.slackerMetrics);
    }

    const cls = "dot " + (broken ? "warn" : connected ? "on" : "off");
    dot.className = cls;
    dot2.className = cls;
    txt.textContent = activity;
    bar.title = "Slacker — " + activity;
    setMinimized(!!s.slackerPillMinimized);
    renderPanel(!!s.slackerPanelOpen);
  }

  const KEYS = [
    "slackerStatus",
    "slackerBackfill",
    "slackerRotatorLast",
    "slackerRotatorEnabled",
    "slackerSelectorBroken",
    "slackerUiHealth",
    "slackerMetrics",
    "slackerPillMinimized",
    "slackerPanelOpen",
  ];
  chrome.storage.local.get(KEYS, render);
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && KEYS.some((k) => k in changes)) {
      chrome.storage.local.get(KEYS, render);
    }
  });
})();
