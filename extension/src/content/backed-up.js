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

  function mark(channel, storedSet) {
    if (onChannel() !== channel) return; // user navigated away since the query
    document.querySelectorAll(S.messageContainer).forEach((c) => {
      const ts = T.tsOf(c);
      if (!ts) return;
      let dot = c.querySelector(":scope > .slacker-stored-dot");
      if (!dot) {
        dot = document.createElement("span");
        dot.className = "slacker-stored-dot";
        dot.style.cssText =
          "position:absolute;left:2px;top:11px;width:6px;height:6px;border-radius:50%;z-index:5;pointer-events:none;";
        if (getComputedStyle(c).position === "static") c.style.position = "relative";
        c.appendChild(dot);
      }
      const stored = storedSet.has(ts);
      dot.style.background = stored ? "#2bac76" : "#c9c9c9";
      dot.title = stored ? "backed up by Slacker" : "not backed up yet";
    });
  }

  chrome.runtime.onMessage.addListener((msg) => {
    if (msg && msg.cmd === "storedResult" && msg.data) {
      mark(msg.data.channel_id, new Set(msg.data.stored || []));
    }
  });

  setInterval(poll, 3000);
})();
