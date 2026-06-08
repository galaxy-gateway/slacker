// Scroll-to-backfill (#42): programmatically scroll the channel message list upward so the
// existing scraper (scraper.js MutationObserver) ingests older messages into the daemon's DB.
// Bounded (max scrolls) and stoppable; reports progress to chrome.storage for the popup.
//
// We do NOT ingest here — scraper.js already captures every row that renders. This file's only
// job is to make older rows render by driving the virtualized scroll container to the top.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;
  const P = globalThis.SLACKER_PROTOCOL;

  const MAX_SCROLLS = 800; // hard cap so a multi-year channel can't run forever
  const SETTLE_MS = 750; // wait for Slack to lazy-load + render each batch
  const STABLE_ROUNDS = 5; // stop once the topmost message stops changing this many rounds

  let running = false;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function progress(p) {
    chrome.storage.local.set({ slackerBackfill: p });
  }

  // Nearest ancestor that actually scrolls (overflow + content taller than the box).
  function scrollableUp(el) {
    let n = el;
    while (n && n !== document.body) {
      if (n.scrollHeight > n.clientHeight + 1) {
        const oy = getComputedStyle(n).overflowY;
        if (oy === "auto" || oy === "scroll") return n;
      }
      n = n.parentElement;
    }
    return null;
  }

  // The virtual-list element that holds message rows (not the empty list or the sidebar's, which
  // share the class). Prefer one inside the primary message pane.
  function messageListEl() {
    const pane = document.querySelector(S.messagePane);
    const scopes = pane ? [pane, document] : [document];
    for (const scope of scopes) {
      for (const el of scope.querySelectorAll(S.messageList)) {
        if (el.querySelector(S.messageContainer)) return el;
      }
    }
    return null;
  }

  // Resolve the element to drive. Slack's virtual list often reports scrollHeight === clientHeight
  // (it is the full-height inner content); the real scroller is an overflow ancestor. Use whichever
  // actually scrolls.
  function findScroller() {
    const inner = messageListEl();
    if (!inner) return null;
    if (inner.scrollHeight > inner.clientHeight + 1) return inner;
    return scrollableUp(inner.parentElement);
  }

  // Timestamp of the oldest message rendered *inside the message scroller* — our progress + done
  // signal. Scoped to the scroller so the sidebar/thread pane can't skew it.
  function topTs(scroller) {
    const first = (scroller || document).querySelector(S.messageContainer);
    return first ? T.tsOf(first) : null;
  }

  // Open each rendered thread root's pane, scrape it, and push a THREAD frame — the channel list
  // never renders reply content, so this is the only way to capture replies (#32). Deduped via
  // `seen` (thread root ts). WARNING: opening a thread marks it read in Slack.
  async function openVisibleThreads(seen) {
    let opened = 0;
    for (const root of document.querySelectorAll(S.messageContainer)) {
      if (!running) break;
      const bar = root.querySelector(S.threadReplyBar);
      if (!bar) continue;
      const ts = T.tsOf(root);
      if (!ts || seen.has(ts)) continue;
      seen.add(ts);
      bar.click();
      await sleep(700); // let the flexpane render
      // Scroll the (virtualized) pane and collect every reply, not just the first window.
      const thread = await T.scrapeThreadPaneFull();
      if (thread) {
        try {
          chrome.runtime.sendMessage({ type: P.THREAD, data: thread });
        } catch (e) {
          /* SW asleep; it will pull later */
        }
        opened++;
      }
      // Close the pane to restore the channel view.
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", code: "Escape", keyCode: 27, bubbles: true })
      );
      await sleep(300);
    }
    return opened;
  }

  // Standalone thread sweep (#32): scroll the channel newest→oldest, opening every thread root's
  // pane to capture replies. Powers the scrape_channel_threads command. Bounded + stoppable.
  async function sweepThreads() {
    running = true;
    const list = findScroller();
    if (!list) {
      running = false;
      return { threads: 0, reason: "no message list (open a channel first)" };
    }
    const seen = new Set();
    let total = 0;
    let scrolls = 0;
    list.scrollTop = list.scrollHeight; // start at the newest
    await sleep(SETTLE_MS);
    while (running && scrolls < MAX_SCROLLS) {
      total += await openVisibleThreads(seen);
      progress({ running: true, done: false, scrolls, reason: `threads: ${total}` });
      const before = list.scrollTop;
      list.scrollTop = Math.max(0, before - Math.round(list.clientHeight * 0.85));
      await sleep(SETTLE_MS);
      scrolls++;
      if (list.scrollTop === before) break; // reached the top
    }
    running = false;
    progress({ running: false, done: true, scrolls, reason: `swept ${total} threads` });
    return { threads: total, scrolls };
  }

  async function run(withThreads) {
    running = true;
    const seenThreads = withThreads ? new Set() : null;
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
      // Open any thread roots now rendered, before scrolling them out of view (#32).
      if (seenThreads) await openVisibleThreads(seenThreads);
      progress({
        running: true,
        done: false,
        scrolls,
        topTs: nowTop,
        reason: seenThreads ? `threads: ${seenThreads.size}` : "",
      });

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
      run(!!msg.withThreads).catch((e) =>
        progress({ running: false, done: true, scrolls: 0, reason: "error: " + (e && e.message) })
      );
    }
    if (msg.cmd === "stopBackfill") {
      running = false;
      // Stop must clear the PERSISTED state even when no loop is active (e.g. a stale running:true
      // left in storage from an earlier session). Otherwise the popup keeps hiding Start and the
      // user is stranded with an inert Stop button.
      progress({ running: false, done: true, scrolls: 0, reason: "stopped" });
    }
  });

  // On load, clear any stale running flag from a prior session — nothing is scrolling yet, so a
  // persisted running:true would wrongly hide Start and freeze the popup at "scrolling… 0 batches".
  chrome.storage.local.get(["slackerBackfill"], (r) => {
    if (r && r.slackerBackfill && r.slackerBackfill.running && !running) {
      progress({ running: false, done: true, scrolls: 0, reason: "ready" });
    }
  });

  // Exposed for the scrape_channel_threads command (actions.js) to drive a thread sweep.
  globalThis.SlackerBackfill = { sweepThreads };
})();
