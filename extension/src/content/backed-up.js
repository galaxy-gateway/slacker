// Backed-up indicator (#58). Shows, per message, whether Slacker has it stored: the content script
// collects the visible message ts, asks the daemon (via the SW: query_stored -> stored_result)
// which are in the DB, and marks each row with a small dot (green = stored, grey = not). Authoritative
// — reflects purge/mute/retention — but injects into Slack's message rows, so it is fragile.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;

  function onChannel() {
    const m = location.pathname.match(/\/client\/[^/]+\/([^/]+)/);
    return m && /^[CGD][A-Z0-9]+$/.test(m[1]) ? m[1] : null;
  }

  function poll() {
    const channel = onChannel();
    if (!channel) return;
    const containers = document.querySelectorAll(S.messageContainer);
    const ts = [];
    containers.forEach((c) => {
      const t = T.tsOf(c);
      if (t) ts.push(t);
    });
    // Rows rendered but no ts parsed → the timestamp selector is stale (#64).
    if (globalThis.SlackerHealth) {
      if (containers.length > 0 && ts.length === 0) globalThis.SlackerHealth.miss("backed-up", S.timestampLink);
      else if (ts.length) globalThis.SlackerHealth.ok("backed-up");
    }
    if (!ts.length) return;
    try {
      chrome.runtime.sendMessage({ cmd: "queryStored", channel_id: channel, ts });
    } catch (e) {
      /* SW asleep; next poll retries */
    }
  }

  // A thin status bar pinned to the row's left edge that widens when the mouse is over the row, with
  // a hover tooltip. Replaces the old dot.
  function ensureBar(c) {
    let bar = c.querySelector(":scope > .slacker-stbar");
    if (bar) return bar;
    bar = document.createElement("div");
    bar.className = "slacker-stbar";
    bar.style.cssText =
      "position:absolute;left:0;top:0;bottom:0;width:3px;z-index:5;border-radius:0 3px 3px 0;" +
      "transition:width .12s ease;pointer-events:auto;opacity:.85;cursor:help;";
    if (getComputedStyle(c).position === "static") c.style.position = "relative";
    c.appendChild(bar);
    // Widen on mouse-near (hovering the row), shrink on leave.
    c.addEventListener("mouseenter", () => (bar.style.width = "8px"));
    c.addEventListener("mouseleave", () => (bar.style.width = "3px"));
    return bar;
  }

  function mark(channel, storedSet) {
    if (onChannel() !== channel) return; // user navigated away since the query
    document.querySelectorAll(S.messageContainer).forEach((c) => {
      const ts = T.tsOf(c);
      if (!ts) return;
      const bar = ensureBar(c);
      const stored = storedSet.has(ts);
      bar.style.background = stored ? "#2bac76" : "#c9c9c9";
      bar.title = stored ? "Slacker: backed up" : "Slacker: not backed up yet";
    });
  }

  chrome.runtime.onMessage.addListener((msg) => {
    if (msg && msg.cmd === "storedResult" && msg.data) {
      mark(msg.data.channel_id, new Set(msg.data.stored || []));
    }
  });

  setInterval(poll, 3000);
})();
