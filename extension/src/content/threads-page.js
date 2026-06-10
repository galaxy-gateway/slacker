// Threads page (aggregated all-threads view) scraper + backfill. The view renders every followed
// thread as a virtual-list group whose row ids encode {CHANNEL_ID}-{ROOT_TS}(-{REPLY_TS}) — so
// channel attribution and thread_ts come from id parsing, with no flexpane opening needed.
// scraper.js deliberately ignores this surface (its rows would otherwise be mis-filed as roots);
// this module owns it and emits standard THREAD frames through the normal ingest path.
//
// Frames carry source: "threads_page" so the daemon can auto-subscribe them — the Threads page
// only shows threads the user follows, which is exactly what the registry's `subscribed` means.
//
// READ-STATE CAVEAT: opening the Threads view can clear Slack's threads unread badge; the
// backfill additionally expands each thread's older replies in place (no flexpane, no per-thread
// open, so no extra read-marking beyond viewing the page).

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;
  const P = globalThis.SLACKER_PROTOCOL;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  const MAX_SCROLLS = 300; // the view only retains a window of threads; bounded regardless
  const SETTLE_MS = 750;
  const STABLE_ROUNDS = 4; // stop once the bottommost row stops changing this many rounds
  const MAX_CLICKS_PER_THREAD = 30; // load-older cap so one giant thread can't run forever

  // thread key `${cid}:${rootTs}` -> last emitted content signature (same scheme as scraper.js).
  const seenSig = new Map();
  let running = false;

  function isOpen() {
    return !!document.querySelector(S.threadsView);
  }

  function progress(p) {
    chrome.storage.local.set({ slackerThreadsBackfill: p });
  }

  // Parse a Threads-view virtual-list-item id. Returns
  // { kind: 'heading'|'root'|'load_older'|'footer'|'reply', channel_id, root_ts, reply_ts? } or null.
  function parseItemId(id) {
    if (!id) return null;
    let m = id.match(/^threads_view_(heading|root|load_older|footer)-([CGD][A-Z0-9]+)-(\d+\.\d+)$/);
    if (m) return { kind: m[1], channel_id: m[2], root_ts: m[3] };
    m = id.match(/^threads_view_([CGD][A-Z0-9]+)-(\d+\.\d+)-(\d+\.\d+)$/);
    if (m) return { kind: "reply", channel_id: m[1], root_ts: m[2], reply_ts: m[3] };
    return null;
  }

  // A reply object from the message_container inside a root/reply row. The row id's ts is the
  // fallback when the timestamp link's data-ts hasn't landed yet.
  function replyOf(row, fallbackTs) {
    const c = row.querySelector(S.messageContainer);
    if (!c) return null;
    const ts = T.tsOf(c) || fallbackTs;
    if (!ts) return null;
    const text = T.textOf(c);
    // A still-truncated body would clobber full text already in the DB (upsert overwrites) —
    // backfill() clicks show-more first; if one survives, skip the reply rather than degrade it.
    if (/…\s*$/.test(text) && row.querySelector(S.messageShowMore)) return null;
    return {
      ts,
      user: T.senderOf(c),
      text,
      reactions: T.reactionsOf(c),
      files: T.filesOf(c),
    };
  }

  // Channel name from a heading row's archives link text (e.g. "all-galaxy-gateway").
  function headingName(row) {
    const a = row.querySelector('a[href*="/archives/"]');
    return a ? (a.textContent || "").trim().replace(/^#/, "") : "";
  }

  // Group every mounted row into THREAD frames keyed `${cid}:${rootTs}`. Partial frames are fine —
  // the daemon's upsert + refresh_thread recompute is idempotent and flag-preserving.
  function collectThreads() {
    const view = document.querySelector(S.threadsView);
    if (!view) return new Map();
    const groups = new Map();
    const group = (p) => {
      const key = `${p.channel_id}:${p.root_ts}`;
      let g = groups.get(key);
      if (!g) {
        g = {
          channel_id: p.channel_id,
          channel_name: "",
          thread_ts: p.root_ts,
          replies: [],
          _byTs: new Map(),
        };
        groups.set(key, g);
      }
      return g;
    };
    for (const row of view.querySelectorAll(S.threadsViewItem)) {
      const p = parseItemId(row.id);
      if (!p) continue;
      const g = group(p);
      if (p.kind === "heading") {
        const name = headingName(row);
        if (name) g.channel_name = name;
      } else if (p.kind === "root" || p.kind === "reply") {
        const r = replyOf(row, p.kind === "root" ? p.root_ts : p.reply_ts);
        if (r && !g._byTs.has(r.ts)) g._byTs.set(r.ts, r);
      }
    }
    for (const g of groups.values()) {
      g.replies = [...g._byTs.values()].sort((a, b) => (a.ts < b.ts ? -1 : a.ts > b.ts ? 1 : 0));
      delete g._byTs;
    }
    // Drop groups with no parsed replies (heading-only windows at the virtualization edge).
    for (const [k, g] of groups) if (!g.replies.length) groups.delete(k);
    return groups;
  }

  function signature(g) {
    const parts = g.replies.map((r) => {
      const rx = (r.reactions || []).map((x) => `${x.emoji}x${x.count}`).join(",");
      return `${r.ts}|${r.text}|${rx}`;
    });
    return `${g.replies.length}#${parts.join("~")}`;
  }

  // Emit every currently-mounted thread whose content changed since its last emit. Marks a thread
  // seen only when the frame actually went out, so a dropped send retries on the next tick.
  function emitVisible() {
    let emitted = 0;
    for (const [key, g] of collectThreads()) {
      const sig = signature(g);
      if (seenSig.get(key) === sig) continue;
      const data = {
        channel_id: g.channel_id,
        channel_name: g.channel_name,
        thread_ts: g.thread_ts,
        replies: g.replies,
        source: "threads_page",
      };
      try {
        chrome.runtime.sendMessage({ type: P.THREAD, data });
        seenSig.set(key, sig);
        emitted++;
      } catch (e) {
        /* SW asleep; next tick retries */
      }
    }
    return emitted;
  }

  // Click the sidebar "Threads" nav item and wait for the view to mount (client-side route — the
  // content scripts survive, same rationale as rotator.js).
  async function navigateToThreadsView() {
    if (isOpen()) return { ok: true };
    const el = document.querySelector(S.sidebarThreadsNav);
    if (!el) return { ok: false, reason: "Threads sidebar item not found (selector may be stale)" };
    (el.closest('[role="treeitem"]') || el).click();
    for (let i = 0; i < 20; i++) {
      await sleep(300);
      if (isOpen()) return { ok: true };
    }
    return { ok: false, reason: "clicked Threads but the view did not mount" };
  }

  // Expand truncated bodies in the Threads view before emitting (bounded; rows re-render in place).
  async function expandShowMore(view) {
    let clicks = 0;
    for (const btn of view.querySelectorAll(S.messageShowMore)) {
      if (!running || clicks >= 20) break;
      if (!btn.closest(S.threadsView)) continue;
      btn.click();
      clicks++;
      await sleep(200);
    }
    return clicks;
  }

  // Click load-older buttons one at a time, re-querying after every click — the virtual list
  // unmounts/remounts rows as content expands. Emits after each click so partial expansions land
  // before their rows scroll out. Per-thread click cap guards against pathological threads.
  async function expandLoadOlder(clickCounts) {
    let clicks = 0;
    for (let guard = 0; running && guard < 200; guard++) {
      const btn = document.querySelector(S.threadsViewLoadOlder);
      if (!btn) break;
      const row = btn.closest('[id^="threads_view_load_older"]');
      const p = row ? parseItemId(row.id) : null;
      const key = p ? `${p.channel_id}:${p.root_ts}` : "?";
      const n = (clickCounts.get(key) || 0) + 1;
      if (n > MAX_CLICKS_PER_THREAD) {
        // Cap reached: hide this row from further matching by scrolling past it is unreliable;
        // just stop expanding this sweep round — the scroll loop moves on.
        break;
      }
      clickCounts.set(key, n);
      btn.click();
      clicks++;
      await sleep(SETTLE_MS);
      emitVisible();
    }
    return clicks;
  }

  // The Threads list's scroll element — same overflow-ancestor resolution as backfill.js, scoped
  // to the Threads view (the sidebar shares the virtual-list class).
  function threadsScroller() {
    const view = document.querySelector(S.threadsView);
    if (!view) return null;
    const inner = view.querySelector(S.messageList) || view;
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

  // Id of the bottommost mounted row — the "no more older threads" signal (the list paginates
  // downward; scrollTop never reliably pins to scrollHeight on a virtual list).
  function bottomItemId() {
    const view = document.querySelector(S.threadsView);
    if (!view) return null;
    const items = view.querySelectorAll(S.threadsViewItem);
    return items.length ? items[items.length - 1].id : null;
  }

  // Sweep the whole Threads page: newest at top, older threads load as we scroll DOWN; each
  // thread's older replies expand in place via its load-older button. Fire-and-forget from the
  // daemon's perspective — THREAD frames stream through normal ingest as they render.
  async function backfill(opts) {
    if (running) return { started: false, reason: "already running" };
    running = true;
    const maxScrolls = Math.min((opts && opts.max_scrolls) || MAX_SCROLLS, MAX_SCROLLS);
    progress({ running: true, done: false, scrolls: 0, threads: 0, reason: "starting" });
    try {
      const nav = await navigateToThreadsView();
      if (!nav.ok) {
        progress({ running: false, done: true, scrolls: 0, threads: 0, reason: nav.reason });
        return { threads: 0, scrolls: 0, reason: nav.reason };
      }
      const sc = threadsScroller();
      const clickCounts = new Map();
      const startSeen = seenSig.size;
      let scrolls = 0;
      let stable = 0;
      let clicks = 0;
      if (sc) sc.scrollTop = 0; // newest threads first
      await sleep(SETTLE_MS);
      let lastBottom = bottomItemId();
      while (running && scrolls < maxScrolls) {
        const view = document.querySelector(S.threadsView);
        if (!view) break; // user navigated away
        await expandShowMore(view);
        clicks += await expandLoadOlder(clickCounts);
        emitVisible();
        progress({
          running: true,
          done: false,
          scrolls,
          threads: seenSig.size - startSeen,
          reason: `expanded ${clicks} reply batches`,
        });
        if (!sc) break; // list fits without scrolling — one pass is the whole page
        const before = sc.scrollTop;
        sc.scrollTop = before + Math.round(sc.clientHeight * 0.85);
        await sleep(SETTLE_MS);
        scrolls++;
        const nowBottom = bottomItemId();
        const noMoreButtons = !document.querySelector(S.threadsViewLoadOlder);
        if (nowBottom && nowBottom === lastBottom && noMoreButtons) {
          stable++;
        } else {
          stable = 0;
        }
        lastBottom = nowBottom;
        if (stable >= STABLE_ROUNDS) break;
      }
      emitVisible();
      const threads = seenSig.size - startSeen;
      const reason = !running
        ? "stopped"
        : scrolls >= maxScrolls
          ? "hit max scrolls — run again to continue"
          : "reached the end of the Threads list";
      progress({ running: false, done: true, scrolls, threads, reason });
      return { threads, scrolls, clicks };
    } catch (e) {
      progress({
        running: false,
        done: true,
        scrolls: 0,
        threads: 0,
        reason: "error: " + ((e && e.message) || e),
      });
      throw e;
    } finally {
      running = false;
    }
  }

  function stop() {
    running = false;
  }

  // Passive capture: while the user (or rotator) sits on the Threads page, emit whatever is
  // mounted — same cadence as scraper.js's re-scan sweep.
  setInterval(() => {
    if (isOpen()) emitVisible();
  }, 3000);

  // Popup-driven sweep (mirrors backfill.js's startBackfill/stopBackfill contract).
  chrome.runtime.onMessage.addListener((msg) => {
    if (!msg) return;
    if (msg.cmd === "startThreadsBackfill") {
      backfill({}).catch(() => {});
    }
    if (msg.cmd === "stopThreadsBackfill") {
      running = false;
      progress({ running: false, done: true, scrolls: 0, threads: 0, reason: "stopped" });
    }
  });

  // Clear a stale running flag from a prior session (same rationale as backfill.js).
  chrome.storage.local.get(["slackerThreadsBackfill"], (r) => {
    if (r && r.slackerThreadsBackfill && r.slackerThreadsBackfill.running && !running) {
      progress({ running: false, done: true, scrolls: 0, threads: 0, reason: "ready" });
    }
  });

  globalThis.SlackerThreadsPage = {
    isOpen,
    parseItemId,
    collectThreads,
    emitVisible,
    navigateToThreadsView,
    backfill,
    stop,
  };
})();
