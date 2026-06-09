// Channel/thread rotator (#47). The service worker drives ONE dedicated background Slack tab
// through a watch-list on a timer; this content script performs the in-page navigation for each
// stop. We deliberately use Slack's own client-side routing (clicking a sidebar channel link) so
// the MutationObserver + content scripts survive between stops — a full reload would tear them down.
// The existing scraper.js captures whatever renders during the dwell; thread capture rides the
// separate scrape_thread path (#32). No new ingest path here.
//
// READ-STATE CAVEAT: navigating into a channel marks it read in Slack. The rotator is therefore
// off by default and opt-in (popup), with the side effect documented.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function currentChannelId() {
    const m = location.pathname.match(/\/client\/[^/]+\/([^/]+)/);
    return m ? m[1] : null;
  }

  // Resolve the sidebar element to click for a watch-list stop. By channel id first (C…/G…/D…),
  // then by the name span's data-qa, then by visible name text. Slack has no <a href> in the
  // sidebar — it client-routes on click of the row.
  function findSidebarChannel(stop) {
    const id = stop.channel_id || "";
    if (/^[CGD][A-Z0-9]+$/.test(id)) {
      const el = document.querySelector(S.sidebarChannelById(id));
      if (el) return el;
    }
    const name = (stop.name || stop.channel_id || "").replace(/^#/, "");
    if (name) {
      const byName = document.querySelector(S.sidebarChannelByName(name));
      if (byName) return byName.closest('[role="treeitem"]') || byName;
      const lower = name.toLowerCase();
      for (const row of document.querySelectorAll(S.sidebarChannelRow)) {
        if ((row.textContent || "").trim().toLowerCase() === lower) return row;
      }
    }
    return null;
  }

  // The sidebar's scrollable element — the overflow ancestor of any rendered sidebar row.
  function sidebarScroller() {
    const row = document.querySelector(S.sidebarChannelRow);
    let n = row ? row.parentElement : null;
    while (n && n !== document.body) {
      if (n.scrollHeight > n.clientHeight + 1) {
        const oy = getComputedStyle(n).overflowY;
        if (oy === "auto" || oy === "scroll") return n;
      }
      n = n.parentElement;
    }
    return null;
  }

  // The sidebar is virtualized, so a watch-list channel may not be in the DOM. Scroll the sidebar
  // (bounded) until its row renders. Returns the element or null.
  async function findSidebarChannelScrolling(stop) {
    let el = findSidebarChannel(stop);
    if (el) return el;
    const sc = sidebarScroller();
    if (!sc) return null;
    sc.scrollTop = 0;
    await sleep(250);
    for (let i = 0; i < 40; i++) {
      el = findSidebarChannel(stop);
      if (el) return el;
      const before = sc.scrollTop;
      sc.scrollTop = before + Math.round(sc.clientHeight * 0.8);
      await sleep(250);
      if (sc.scrollTop === before) break; // reached the bottom
    }
    return findSidebarChannel(stop);
  }

  // The channel id a sidebar element represents, from its data attributes (handles both the inner
  // row and the treeitem). Lets us tell "already on this channel" from "click did nothing".
  function channelIdOfRow(el) {
    const onSelf =
      el.getAttribute("data-qa-channel-sidebar-channel-id") ||
      el.getAttribute("data-item-key") ||
      (/^[CGD][A-Z0-9]+$/.test(el.id) ? el.id : null);
    if (onSelf) return onSelf;
    const item = el.closest("[data-item-key]");
    if (item) return item.getAttribute("data-item-key");
    const inner = el.querySelector("[data-qa-channel-sidebar-channel-id]");
    return inner ? inner.getAttribute("data-qa-channel-sidebar-channel-id") : null;
  }

  async function navigateTo(stop) {
    const before = currentChannelId();
    const el = await findSidebarChannelScrolling(stop);
    if (!el) return { ok: false, reason: "channel not found in sidebar" };
    // Resolve the real target id from the row (works for name stops too).
    const targetId = channelIdOfRow(el);
    if (targetId && before === targetId) return { ok: true }; // already on this channel
    // Click the inner clickable, not the treeitem — Slack's nav handler is on the inner row.
    const target = el.matches(S.sidebarChannelClickable)
      ? el
      : el.querySelector(S.sidebarChannelClickable) || el;
    target.click();
    // Wait for Slack's router to swap the route (client-side, no reload).
    for (let i = 0; i < 20; i++) {
      await sleep(300);
      const now = currentChannelId();
      if (targetId ? now === targetId : now && now !== before) return { ok: true };
    }
    const now = currentChannelId();
    if (now && now !== before) return { ok: true };
    return { ok: false, reason: "clicked but route did not change" };
  }

  function report(stop, phase) {
    chrome.storage.local.set({
      slackerRotatorLast: {
        channel_id: stop.channel_id,
        name: stop.name || stop.channel_id,
        phase,
      },
    });
  }

  // The message pane's scroll element (overflow ancestor of the message list), same resolution as
  // backfill — Slack's virtual-list element is the full-height inner content, not the scroller.
  function messageScroller() {
    const pane = document.querySelector(S.messagePane);
    let inner = null;
    for (const el of (pane || document).querySelectorAll(S.messageList)) {
      if (el.querySelector(S.messageContainer)) {
        inner = el;
        break;
      }
    }
    if (!inner) return null;
    if (inner.scrollHeight > inner.clientHeight + 1) return inner;
    let n = inner.parentElement;
    while (n && n !== document.body) {
      if (n.scrollHeight > n.clientHeight + 1) {
        const oy = getComputedStyle(n).overflowY;
        if (oy === "auto" || oy === "scroll") return n;
      }
      n = n.parentElement;
    }
    return null;
  }

  // Slack may open a channel at the unread marker rather than the bottom, leaving the newest
  // messages unrendered. Jump to the bottom so the latest mount and scraper.js ingests them.
  // Returns a short diagnostic string (reported to the pill + console) so we can see what happened
  // in the background tab — where the scroller may resolve differently than in a focused tab.
  async function scrollToBottom() {
    // Slack does not render a hidden (background) tab's message list, so there's nothing to scroll
    // or scrape. Only a tab that is the active/foreground tab of its window renders.
    let info = document.hidden
      ? "tab hidden — Slack throttles background tabs; make the rotation tab the active tab of a separate window"
      : "no scroller";
    for (let i = 0; i < 8; i++) {
      const sc = messageScroller();
      if (!sc) {
        await sleep(300);
        continue;
      }
      sc.scrollTop = sc.scrollHeight; // jump to bottom; Slack lazy-loads, so repeat
      await sleep(300);
      info = "sh=" + sc.scrollHeight + " ch=" + sc.clientHeight + " top=" + Math.round(sc.scrollTop);
      if (sc.scrollTop + sc.clientHeight >= sc.scrollHeight - 4) break; // settled at bottom
    }
    try {
      console.log("Slacker rotator scrollToBottom:", info);
    } catch (e) {
      /* ignore */
    }
    return info;
  }

  // One stop: navigate, pull the newest window into the DOM, dwell so scraper.js ingests it.
  async function rotateOnce(stop, dwellMs) {
    try {
      report(stop, "navigating");
      const r = await navigateTo(stop);
      if (!r.ok) {
        report(stop, "nav-failed — " + r.reason);
        return;
      }
      report(stop, "loading");
      const info = await scrollToBottom();
      report(stop, "dwelling (" + info + ")");
      await sleep(dwellMs || 8000);
    } catch (e) {
      report(stop, "error — " + (e && e.message ? e.message : e));
    }
  }

  // Content-owned rotation loop (#47). The service worker designates this tab as the driver and
  // pushes config; the loop then advances stops back-to-back with no gap, instead of one stop per
  // 25s keepalive tick. Living in-page means it survives MV3 service-worker death and is not bound
  // to the ~25s alarm floor. `startRotation` is idempotent: it refreshes config and starts the loop
  // only if not already running; `stopRotation` lets the loop exit after the current stop.
  const getLocal = (keys) => new Promise((r) => chrome.storage.local.get(keys, r));
  const setLocal = (obj) => new Promise((r) => chrome.storage.local.set(obj, r));
  let loopActive = false;
  let loopRunning = false;
  let cfg = { watchlist: [], dwellMs: 8000 };

  async function runLoop() {
    if (loopRunning) return; // already looping — startRotation just updated cfg
    loopRunning = true;
    try {
      const stored = await getLocal(["slackerRotatorCursor"]);
      let cursor = stored.slackerRotatorCursor ?? -1;
      while (loopActive) {
        const list = cfg.watchlist || [];
        if (!list.length) {
          await sleep(1000);
          continue;
        }
        const n = list.length;
        cursor = ((((cursor + 1) % n) + n) % n);
        await setLocal({ slackerRotatorCursor: cursor });
        await rotateOnce(list[cursor], cfg.dwellMs);
      }
    } finally {
      loopRunning = false;
    }
  }

  chrome.runtime.onMessage.addListener((msg) => {
    if (!msg) return;
    if (msg.cmd === "startRotation") {
      if (msg.config) cfg = msg.config;
      loopActive = true;
      runLoop();
    } else if (msg.cmd === "stopRotation") {
      loopActive = false;
    }
  });

  // Exposed so the navigate command (actions.js) can drive the tab on demand.
  globalThis.SlackerRotator = { navigateTo, scrollToBottom };
})();
