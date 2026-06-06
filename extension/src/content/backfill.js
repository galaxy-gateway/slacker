// Scroll-to-backfill (#42): programmatically scroll the channel message list upward so the
// existing scraper (scraper.js MutationObserver) ingests older messages into the daemon's DB.
// Bounded (max scrolls) and stoppable; reports progress to chrome.storage for the popup.
//
// We do NOT ingest here — scraper.js already captures every row that renders. This file's only
// job is to make older rows render by driving the virtualized scroll container to the top.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;

  const MAX_SCROLLS = 800; // hard cap so a multi-year channel can't run forever
  const SETTLE_MS = 750; // wait for Slack to lazy-load + render each batch
  const STABLE_ROUNDS = 5; // stop once the topmost message stops changing this many rounds

  let running = false;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function progress(p) {
    chrome.storage.local.set({ slackerBackfill: p });
  }

  // Resolve the channel's message scroller. The sidebar (channels/DMs) renders the same
  // virtual-list class, so a bare document query can grab the wrong element and scroll nothing.
  // Prefer the scroller inside the primary message pane; fall back to whichever virtual list
  // actually contains message rows.
  function findScroller() {
    const pane = document.querySelector(S.messagePane);
    const scoped = pane && pane.querySelector(S.messageList);
    if (scoped) return scoped;
    for (const el of document.querySelectorAll(S.messageList)) {
      if (el.querySelector(S.messageContainer)) return el;
    }
    return null;
  }

  // Timestamp of the oldest message rendered *inside the message scroller* — our progress + done
  // signal. Scoped to the scroller so the sidebar/thread pane can't skew it.
  function topTs(scroller) {
    const first = (scroller || document).querySelector(S.messageContainer);
    return first ? T.tsOf(first) : null;
  }

  async function run() {
    running = true;
    // Emit progress up-front so the popup leaves its "starting" placeholder the moment the loop
    // is actually live — a frozen 0-batches reading then unambiguously means run() never started.
    progress({ running: true, done: false, scrolls: 0, topTs: null, reason: "starting" });

    const list = findScroller();
    if (!list) {
      running = false;
      progress({
        running: false,
        done: true,
        scrolls: 0,
        reason: "no message list on this page (open a channel first)",
      });
      return;
    }
    // Nothing to backfill if the pane isn't actually scrollable (all history already fits).
    if (list.scrollHeight <= list.clientHeight + 1) {
      running = false;
      progress({
        running: false,
        done: true,
        scrolls: 0,
        topTs: topTs(list),
        reason: "channel fully loaded (nothing older to fetch)",
      });
      return;
    }

    let scrolls = 0;
    let stable = 0;
    let lastTop = topTs(list);
    progress({ running: true, done: false, scrolls: 0, topTs: lastTop, reason: "" });

    while (running && scrolls < MAX_SCROLLS) {
      const before = list.scrollTop;
      // Jump up ~85% of a viewport; Slack prepends older messages when we near the top.
      list.scrollTop = Math.max(0, before - Math.round(list.clientHeight * 0.85));
      await sleep(SETTLE_MS);
      scrolls++;

      const nowTop = topTs(list);
      // "Done" when the oldest rendered message stops changing for several rounds: Slack has no
      // older content to prepend. We don't gate on scrollTop reaching 0 — the virtualized
      // container often keeps a top sentinel and never reports exactly 0.
      if (nowTop && nowTop === lastTop) {
        stable++;
      } else {
        stable = 0;
      }
      lastTop = nowTop;
      progress({ running: true, done: false, scrolls, topTs: nowTop, reason: "" });

      if (stable >= STABLE_ROUNDS) break;
    }

    const reason = !running
      ? "stopped"
      : scrolls >= MAX_SCROLLS
        ? "hit max scrolls (channel very long) — run again to continue"
        : "reached channel start";
    running = false;
    progress({ running: false, done: true, scrolls, topTs: lastTop, reason });
  }

  chrome.runtime.onMessage.addListener((msg) => {
    if (!msg) return;
    if (msg.cmd === "startBackfill") {
      if (running) return; // already scrolling; ignore re-entry
      // Surface any unexpected throw instead of letting the listener die silently (which would
      // leave the popup frozen on its placeholder forever).
      run().catch((e) =>
        progress({ running: false, done: true, scrolls: 0, reason: "error: " + (e && e.message) })
      );
    }
    if (msg.cmd === "stopBackfill") running = false;
  });
})();
