// In-page status bar (Phase 7). A full-width, read-only bar pinned to the very bottom of every
// Slack page the extension runs on (focused or background), so what Slacker is doing is always
// visible without the popup — connection + current activity + selector-health. Rendered in a Shadow
// DOM so Slack's CSS can't touch it, and it only READS chrome.storage — it never touches Slack's
// DOM. The bar is the header of a bottom-anchored dock: the controls panel docks directly BELOW it
// and expands the dock upward, pushing Slack's content up (never overlaying). The expand chevron is
// a single icon that rotates 180deg between collapsed/open. Click the dash to minimize the bar to a
// small corner handle; the choice persists across pages.

(function () {
  if (window.__slackerPill) return; // guard against double injection
  window.__slackerPill = true;

  const host = document.createElement("div");
  host.style.cssText = "position:fixed;z-index:2147483647;inset:auto 0 0 0;pointer-events:none;";
  const root = host.attachShadow({ mode: "open" });
  root.innerHTML =
    "<style>" +
    // The dock is a single bottom-anchored flex column: bar (header) on top, panel (body) below it.
    // Anchored at bottom:0, so growing the panel grows the column upward and pushes Slack's content
    // up via the reserve style. pointer-events:none lets clicks fall through the column's gaps.
    ".dock{pointer-events:none;position:fixed;left:0;right:0;bottom:0;z-index:2;" +
    "display:flex;flex-direction:column;}" +
    ".bar{pointer-events:auto;box-sizing:border-box;flex:none;" +
    "font:12px/1.4 -apple-system,BlinkMacSystemFont,system-ui,sans-serif;background:#1d1c1d;" +
    "color:#fff;padding:5px 14px;display:flex;align-items:center;gap:10px;" +
    "box-shadow:0 -1px 6px rgba(0,0,0,.3);}" +
    ".dot{width:8px;height:8px;border-radius:50%;background:#9aa;flex:none;}" +
    ".dot.on{background:#2bac76;}.dot.off{background:#e01e5a;}.dot.warn{background:#ecb22e;}" +
    ".name{font-weight:600;flex:none;}" +
    ".pills{display:flex;gap:6px;flex:none;}" +
    ".pill{display:inline-flex;align-items:center;font-size:10px;font-weight:700;letter-spacing:.03em;" +
    "padding:1px 6px;border-radius:4px;background:#ecb22e;color:#1d1c1d;flex:none;}" +
    ".pill.rot{background:#2bac76;}" +
    ".pill.norole{background:#e01e5a;color:#fff;}" +
    ".pill.primary{background:#4a5568;color:#fff;}" +
    ".txt{flex:1;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;opacity:.92;}" +
    ".ico{pointer-events:auto;flex:none;cursor:pointer;opacity:.7;font-size:15px;line-height:1;" +
    "padding:2px 6px;border-radius:5px;}" +
    ".ico:hover{opacity:1;background:rgba(255,255,255,.12);}" +
    // Single chevron that rotates: collapsed points down (panel hidden below), open points up.
    // Drawn as a centered SVG so it stays visually centered in BOTH states — a glyph would shift
    // because its vertical metrics are asymmetric and flip under rotation.
    ".chev{display:inline-flex;align-items:center;justify-content:center;" +
    "transition:transform .2s ease;transform-origin:50% 50%;}" +
    ".chev svg{display:block;}" +
    ".chev.open{transform:rotate(180deg);}" +
    ".warnbadge{pointer-events:auto;flex:none;cursor:pointer;color:#ecb22e;font-size:11px;font-weight:600;" +
    "line-height:1;padding:2px 6px;border-radius:5px;}" +
    ".warnbadge:hover{background:rgba(236,178,46,.16);}" +
    ".handle{pointer-events:auto;position:fixed;right:10px;bottom:10px;width:24px;height:24px;" +
    "border-radius:50%;background:#1d1c1d;box-shadow:0 1px 4px rgba(0,0,0,.4);cursor:pointer;" +
    "display:flex;align-items:center;justify-content:center;}" +
    ".panel{pointer-events:auto;flex:none;height:0;" +
    "box-sizing:border-box;background:#1d1c1d;border-top:1px solid #3a3a3a;overflow:hidden;" +
    "transition:height .2s ease;}" +
    // Dark bg + color-scheme on the iframe element so it never flashes white before popup.html's
    // CSS paints (the panel animates open over this, so an unpainted iframe stays dark, not white).
    ".panel iframe{width:100%;height:100%;border:0;display:block;background:#1d1c1d;color-scheme:dark;}" +
    ".hidden{display:none;}" +
    "</style>" +
    '<div class="dock" id="dock">' +
    '<div class="bar" id="bar">' +
    '<span class="dot" id="d"></span><span class="name">Slacker</span>' +
    '<span class="pills" id="p"></span>' +
    '<span class="txt" id="t"></span>' +
    '<span class="warnbadge hidden" id="w" title="UI selector warnings — open Status tab"></span>' +
    '<span class="ico chev" id="g" title="expand controls">' +
    '<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">' +
    '<path d="M2.5 4.5 L6 8 L9.5 4.5" fill="none" stroke="currentColor" stroke-width="1.6" ' +
    'stroke-linecap="round" stroke-linejoin="round"/></svg></span>' +
    '<span class="ico" id="x" title="hide bar">—</span></div>' +
    '<div class="panel" id="panel"></div></div>' +
    '<div class="handle hidden" id="h" title="Slacker"><span class="dot" id="d2"></span></div>';
  (document.body || document.documentElement).appendChild(host);

  const bar = root.getElementById("bar");
  const handle = root.getElementById("h");
  const dot = root.getElementById("d");
  const dot2 = root.getElementById("d2");
  const txt = root.getElementById("t");
  const panel = root.getElementById("panel");
  const gBtn = root.getElementById("g");
  const wBtn = root.getElementById("w");
  const pillsEl = root.getElementById("p");

  // Clicking the ⚠ badge opens the controls panel on the Status tab, where the warnings live with
  // an Ignore button — they are no longer dumped into the activity line.
  wBtn.addEventListener("click", () => {
    chrome.storage.local.set({ slackerPanelOpen: true, slackerActiveTab: "status" });
  });

  // Controls panel (#68): the popup, embedded as an iframe, expanded from the bar. Lazily created.
  gBtn.addEventListener("click", () => {
    chrome.storage.local.get(["slackerPanelOpen"], (r) =>
      chrome.storage.local.set({ slackerPanelOpen: !r.slackerPanelOpen })
    );
  });
  let minimized = false;
  let panelOpen = false;
  function renderPanel(open) {
    panelOpen = open;
    if (open && !panel.firstChild) {
      const frame = document.createElement("iframe");
      // ?embed=1 tells popup.js it is the in-page panel, not the browser-action popup, so it hides
      // the Slacker header + connection pill (redundant with the status bar hosting it).
      frame.src = chrome.runtime.getURL("src/popup/popup.html") + "?embed=1";
      panel.appendChild(frame);
    }
    layout();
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

  // Size the panel and reserve the full dock height (bar header + panel body) so the whole stack
  // pushes Slack's content UP instead of overlaying it. The dock grows upward from bottom:0.
  function layout() {
    const barH = minimized ? 0 : Math.ceil(bar.getBoundingClientRect().height) || 26;
    // Never show the panel while the bar is hidden (no toggle would be reachable). Cap at 300px;
    // the embedded popup (iframe) scrolls internally when its content is taller.
    const panelH = panelOpen && !minimized ? Math.min(300, window.innerHeight - barH - 20) : 0;
    panel.style.height = panelH + "px";
    applyReserve(minimized ? 0 : barH + panelH);
    gBtn.classList.toggle("open", panelOpen);
    gBtn.title = panelOpen ? "collapse controls" : "expand controls";
  }

  function setMinimized(min) {
    minimized = min;
    bar.classList.toggle("hidden", min);
    handle.classList.toggle("hidden", !min);
    layout();
  }
  // Keep the reserved space in sync with the bar's height and the window size.
  if (window.ResizeObserver) {
    new ResizeObserver(() => layout()).observe(bar);
  }
  window.addEventListener("resize", layout);

  root.getElementById("x").addEventListener("click", () => {
    // Hiding the bar also closes the panel — otherwise the panel stays up with no toggle to
    // collapse it (the bar that hosts the toggle is gone).
    chrome.storage.local.set({ slackerPillMinimized: true, slackerPanelOpen: false });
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

    // Visible UI-health misses = those whose count exceeds the dismissed count (see popup.js).
    // These surface as the ⚠ badge + the Status tab, NOT inline in the activity line.
    const ui = s.slackerUiHealth || {};
    const ignored = s.slackerUiHealthIgnored || {};
    const uiMiss = Object.keys(ui).filter((k) => (ui[k].count || 0) > (ignored[k] || 0));
    wBtn.classList.toggle("hidden", uiMiss.length === 0);
    wBtn.textContent = uiMiss.length ? "⚠ " + uiMiss.length + " settings" : "";
    wBtn.title = uiMiss.length ? "UI selector missing: " + uiMiss.join(", ") + " — open Status tab" : "";

    // Running-state shows as pills (#75) so the activity line stays a clean metrics/status string.
    pillsEl.innerHTML = "";
    const addPill = (cls, label, title) => {
      const e = document.createElement("span");
      e.className = "pill" + (cls ? " " + cls : "");
      e.textContent = label;
      if (title) e.title = title;
      pillsEl.appendChild(e);
    };
    // This tab's role (#tab-roles). Passive scraping happens in every tab; the pill is about
    // *automatic navigation* (the rotator) so it is obvious which tab gets driven and which one is
    // left alone for you to use. No pill when the rotator is off (rotator-off note) — nothing is
    // being auto-navigated.
    if (tabRole === "rotation") {
      addPill("rot", "ROTATION TAB", "Slacker auto-cycles channels in this background tab — leave it open");
    } else if (tabRole === "rotation-fg") {
      addPill(
        "norole",
        "ROTATING THIS TAB",
        "No other tab available, so Slacker is navigating the tab you are using. Open a 2nd Slack tab (ideally in another window) or pin one to move rotation off your view."
      );
    } else if (
      tabRole === "main" &&
      (tabNote === "only-focused-tab" || tabNote === "no-slack-tab" ||
        tabNote === "pinned-tab-closed" || tabNote === "no-rotation-tab")
    ) {
      addPill(
        "norole",
        "NO ROTATION TAB",
        "Rotator is on but has no background tab to drive. Open a 2nd Slack tab, pin one, or enable active-tab rotation in the popup. (Passive scraping of what you view still works.)"
      );
    } else if (tabRole === "main" && tabNote === "rotation-tab-exists") {
      // Rotator is driving a background tab elsewhere; this tab is yours and is left alone. Label it
      // positively so absence-of-pill is never mistaken for an unknown role.
      addPill(
        "primary",
        "PRIMARY TAB",
        "Slacker auto-navigates a background rotation tab, not this one — safe to use."
      );
    }
    if (b && b.running) addPill("", "BACKFILL" + (b.scrolls ? " " + b.scrolls : ""));
    if (s.slackerRotatorEnabled && r && r.phase && r.phase !== "done") addPill("rot", "ROTATING");

    let activity;
    if (broken) {
      activity = "⚠ selectors may be broken — see docs/troubleshooting.md";
    } else if (!connected) {
      activity = "daemon offline (ws://127.0.0.1:8765) — start it with make serve";
    } else {
      activity = metricsStr(s.slackerMetrics);
    }

    const cls = "dot " + (broken || uiMiss.length ? "warn" : connected ? "on" : "off");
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
    "slackerUiHealthIgnored",
    "slackerMetrics",
    "slackerPillMinimized",
    "slackerPanelOpen",
  ];
  // Tab role (#tab-roles) arrives as a pushed message, not via storage (it is per-tab; storage is
  // global). Cache it and re-render the bar so the role pill updates live as focus/tabs change.
  let tabRole = null;
  let tabNote = null;
  chrome.runtime.onMessage.addListener((msg) => {
    if (msg && msg.cmd === "tabRole") {
      tabRole = msg.role;
      tabNote = msg.note || null;
      chrome.storage.local.get(KEYS, render);
    }
  });
  // Ask the SW which role this tab has now, so the pill is correct before the next focus change.
  try {
    chrome.runtime.sendMessage({ cmd: "requestTabRole" }, () => void chrome.runtime.lastError);
  } catch (e) {
    /* SW asleep; keepalive will push the role within ~25s */
  }

  chrome.storage.local.get(KEYS, render);
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && KEYS.some((k) => k in changes)) {
      chrome.storage.local.get(KEYS, render);
    }
  });
})();
