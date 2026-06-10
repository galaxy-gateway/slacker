// Write-as-user DOM actions (#23/#24). Performs send/reply/react/mark-read in the live Slack page
// when the daemon relays a `command` (already gated by the server-side write policy, #22). Each
// action is additionally **confirmed in-page** before it touches the DOM.
//
// FRAGILE: these mutate Slack's Quill editor / reaction UI. Selectors live in selectors.js; the
// submit mechanics here are best-effort and need verification against the live Slack web app.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const P = globalThis.SLACKER_PROTOCOL;
  const T = globalThis.SlackerThread;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  // Only write actions need the in-page confirm; reads/scrapes (#32) run silently.
  const WRITE_ACTIONS = new Set(["send_message", "reply_in_thread", "add_reaction", "mark_read"]);

  function confirmAction(action, a) {
    // Server-authoritative bypass (#22): the daemon sets skip_confirm from the write policy.
    // When on, the gate already approved this write, so we skip the last in-page checkpoint.
    if (a.skip_confirm) return true;
    const c = a.channel || "this channel";
    switch (action) {
      case "send_message":
        return confirm(`Slacker — send to #${c} as you?\n\n${a.text}`);
      case "reply_in_thread":
        return confirm(`Slacker — reply in thread (#${c}) as you?\n\n${a.text}`);
      case "add_reaction":
        return confirm(`Slacker — react :${a.emoji}: in #${c} as you?`);
      case "mark_read":
        return confirm(`Slacker — mark #${c} read?`);
      default:
        return false;
    }
  }

  // Insert text into a Quill contenteditable so Slack's editor registers it.
  async function typeInto(editor, text) {
    editor.focus();
    document.execCommand("selectAll", false, null);
    document.execCommand("insertText", false, text);
    editor.dispatchEvent(new InputEvent("input", { bubbles: true }));
    await sleep(60);
  }

  function pressEnter(el) {
    for (const type of ["keydown", "keypress", "keyup"]) {
      el.dispatchEvent(
        new KeyboardEvent(type, {
          key: "Enter",
          code: "Enter",
          keyCode: 13,
          which: 13,
          bubbles: true,
          cancelable: true,
        })
      );
    }
  }

  // Find a composer; `scope` lets us target the thread pane vs the channel.
  function composerIn(scope) {
    return (scope || document).querySelector(S.composeBox);
  }

  async function submitText(scope, text) {
    const editor = composerIn(scope);
    if (!editor) throw new Error("compose box not found (is the channel/thread open?)");
    await typeInto(editor, text);
    await sleep(80);
    const sendBtn = (scope || document).querySelector(S.sendButton);
    if (sendBtn && !sendBtn.disabled) sendBtn.click();
    else pressEnter(editor);
    await sleep(120);
    return { submitted: true };
  }

  async function sendMessage(a) {
    return submitText(document, a.text);
  }

  // Reveal a message row's hover toolbar so its action buttons mount.
  async function hoverRow(el) {
    for (const type of ["pointerover", "pointerenter", "mouseover", "mouseenter", "mousemove"]) {
      el.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true }));
    }
    await sleep(150);
  }

  // Locate the root message row to thread off of. `thread_ts` may be a real numeric ts (matched
  // against the row's data-ts) OR — to sidestep ts round-trip mangling — any unique text snippet of
  // the root, matched against the row's rendered text. Only rows currently mounted in the virtual
  // list are searchable, so the root must be in view (it is, for a recent message).
  function findRoot(a) {
    const key = (a.thread_ts || "").trim();
    if (!key) return null;
    const rows = Array.from(document.querySelectorAll(S.messageContainer));
    if (/^[0-9]+\.[0-9]+$/.test(key)) {
      return rows.find((c) => T.tsOf(c) === key) || null;
    }
    return rows.find((c) => (c.innerText || "").includes(key)) || null;
  }

  // Open the thread pane for a root row: click its existing reply bar if it already has replies,
  // else hover and click the "Reply in thread" toolbar button to START the thread. Waits for the
  // flexpane to mount.
  async function openThreadFor(root) {
    const bar = root.querySelector(S.threadReplyBar);
    if (bar) {
      bar.click();
    } else {
      await hoverRow(root);
      const btn = root.querySelector(S.startThreadButton) || document.querySelector(S.startThreadButton);
      if (!btn) throw new Error("reply-in-thread button not found (hover selector stale — see selectors.js)");
      btn.click();
    }
    for (let i = 0; i < 30; i++) {
      const pane = document.querySelector(S.threadPane);
      if (pane && pane.querySelector(S.composeBox)) return pane;
      await sleep(100);
    }
    throw new Error("thread pane did not open");
  }

  async function replyInThread(a) {
    // If a pane is already open, post there (lets the caller pile many replies into one thread).
    // Otherwise open the thread on the named root first — no manual click required.
    let pane = document.querySelector(S.threadPane);
    if (!pane) {
      const root = findRoot(a);
      if (!root)
        throw new Error("thread root not in view (scroll it into view, or pass a unique text marker as thread_ts)");
      pane = await openThreadFor(root);
    }
    return submitText(pane, a.text);
  }

  async function addReaction(a) {
    // Best-effort: open the message's reaction picker and pick by name. Highly UI-dependent.
    const btn = document.querySelector(S.addReactionButton);
    if (!btn) throw new Error("reaction button not found (hover the target message first)");
    btn.click();
    await sleep(300);
    const search = document.querySelector(S.emojiPickerSearch);
    if (!search) throw new Error("emoji picker did not open");
    search.focus();
    document.execCommand("insertText", false, a.emoji);
    await sleep(300);
    pressEnter(search);
    await sleep(120);
    return { reacted: a.emoji };
  }

  // Find a rendered message container by its ts (matches the timestamp link's data-ts).
  function findMessageByTs(ts) {
    for (const c of document.querySelectorAll(S.messageContainer)) {
      const link = c.querySelector(S.timestampLink);
      if (link && link.getAttribute(S.timestampTsAttr) === ts) return c;
    }
    return null;
  }

  // The channel's scrolling element. Slack's virtual-list element is the full-height inner content
  // (scrollHeight === clientHeight), so the real scroller is an overflow ancestor — same resolution
  // backfill.js uses. Scoped to the message pane so we don't grab the sidebar.
  function channelScroller() {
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

  // A virtualized channel only mounts the visible window of messages, so a subscribed thread's root
  // is often not in the DOM. Scroll up (bounded) until it renders. Returns the container or null.
  async function scrollToFindMessage(ts) {
    let hit = findMessageByTs(ts);
    if (hit) return hit;
    const sc = channelScroller();
    if (!sc) return null;
    for (let i = 0; i < 30; i++) {
      const before = sc.scrollTop;
      sc.scrollTop = Math.max(0, before - Math.round(sc.clientHeight * 0.85));
      await sleep(450); // let Slack lazy-load + render the older window
      hit = findMessageByTs(ts);
      if (hit) return hit;
      if (sc.scrollTop === before) break; // pinned at the top — no older content to load
    }
    return findMessageByTs(ts);
  }

  // Headless thread re-scrape (#32): open the thread pane for a subscribed thread, scrape it, and
  // push a THREAD frame. Best-effort and DOM-fragile — only works when the root message is rendered
  // in the current view (cross-channel positioning is the rotator's job, #47).
  async function scrapeThread(a) {
    const ts = a.thread_ts;
    if (!ts) throw new Error("scrape_thread requires thread_ts");
    // The root may be virtualized out — scroll the channel to bring it into the DOM. Cross-channel
    // positioning (being on the right channel at all) is still the rotator's job (#47).
    const root = await scrollToFindMessage(ts);
    if (!root) {
      throw new Error("thread root not found in this channel (wrong channel, or older than backfill)");
    }
    const opener = root.querySelector(S.threadReplyBar) || document.querySelector(S.threadReplyBar);
    if (!opener) throw new Error("no reply bar to open the thread (selector may be stale)");
    opener.click();
    await sleep(700); // let the flexpane render
    // Scroll the (virtualized) pane and collect every reply, not just the first window.
    const thread = await T.scrapeThreadPaneFull();
    if (!thread) throw new Error("thread pane did not render");
    // Send through the same path the scraper uses; the daemon ingests + refreshes the registry.
    try {
      chrome.runtime.sendMessage({ type: P.THREAD, data: thread });
    } catch (e) {
      /* SW asleep; it will pull later */
    }
    // Close the pane to restore the user's view.
    document.body.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", code: "Escape", keyCode: 27, bubbles: true })
    );
    return { scraped: thread.replies.length, thread_ts: ts };
  }

  async function markRead(_a) {
    // Slack marks the focused channel read on Escape. Best-effort + unreliable.
    const list = document.querySelector(S.messageList) || document.body;
    list.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", code: "Escape", keyCode: 27, bubbles: true })
    );
    return { marked: true, note: "best-effort" };
  }

  // Sweep every thread in the open channel (#32): delegates to backfill.js, which scrolls the
  // channel and opens each thread root's pane. Requires the requested channel to be open.
  async function scrapeChannelThreads(a) {
    if (a.channel_id && T.parseChannelId() !== a.channel_id) {
      throw new Error("open the requested channel first (a different channel is showing)");
    }
    const sweep = globalThis.SlackerBackfill && globalThis.SlackerBackfill.sweepThreads;
    if (!sweep) throw new Error("backfill module not loaded");
    return await sweep();
  }

  // Navigate the live Slack tab to a channel on command (agent-driven). Reuses the rotator's
  // client-side nav + scroll-to-bottom so the newest messages render and get scraped. The special
  // target "threads" opens the built-in Threads page (aggregated all-threads view) instead.
  async function navigate(a) {
    if (a.channel_id === "threads" || a.name === "threads") {
      const TP = globalThis.SlackerThreadsPage;
      if (!TP) throw new Error("threads-page module not loaded");
      const r = await TP.navigateToThreadsView();
      if (!r.ok) throw new Error(r.reason || "navigation failed");
      return { navigated: true, view: "threads_page" };
    }
    const R = globalThis.SlackerRotator;
    if (!R) throw new Error("rotator module not loaded");
    const r = await R.navigateTo({ channel_id: a.channel_id, name: a.name });
    if (!r.ok) throw new Error(r.reason || "navigation failed");
    await R.scrollToBottom();
    return { navigated: true, channel_id: T.parseChannelId() };
  }

  // Report what the live tab is currently showing so an agent can summarize it without naming a
  // channel (#9). Prefer an open thread pane over the channel behind it. Identity only — the MCP
  // side reads the actual messages/stats from the DB.
  async function currentView() {
    const pane = T.scrapeThreadPane && T.scrapeThreadPane();
    if (pane && pane.channel_id && pane.thread_ts) {
      return {
        kind: "thread",
        channel_id: pane.channel_id,
        channel_name: pane.channel_name || "",
        thread_ts: pane.thread_ts,
      };
    }
    const TP = globalThis.SlackerThreadsPage;
    if (TP && TP.isOpen()) {
      return { kind: "threads_page" };
    }
    const cid = T.parseChannelId();
    if (T.realChannelId(cid)) {
      return { kind: "channel", channel_id: cid, channel_name: T.channelName() };
    }
    return { kind: "none", reason: "no channel or thread is open in the current view" };
  }

  const HANDLERS = {
    send_message: sendMessage,
    reply_in_thread: replyInThread,
    add_reaction: addReaction,
    mark_read: markRead,
    scrape_thread: scrapeThread,
    scrape_channel_threads: scrapeChannelThreads,
    // Sweep the aggregated Threads page (navigates there itself if needed). Fire-and-forget on
    // the daemon side; THREAD frames stream through normal ingest as the sweep runs.
    scrape_threads_page: (a) => {
      const TP = globalThis.SlackerThreadsPage;
      if (!TP) throw new Error("threads-page module not loaded");
      return TP.backfill(a || {});
    },
    navigate: navigate,
    current_view: currentView,
    search_slack: (a) => globalThis.SlackerSearch.run(a.query, a.limit),
  };

  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (!msg || msg.cmd !== "command") return; // not for us
    const { action, args } = msg;
    const handler = HANDLERS[action];
    if (!handler) {
      sendResponse({ ok: false, error: `unknown action: ${action}` });
      return; // sync
    }
    (async () => {
      try {
        if (WRITE_ACTIONS.has(action) && !confirmAction(action, args || {})) {
          sendResponse({ ok: false, error: "user declined in-page confirmation" });
          return;
        }
        const data = await handler(args || {});
        sendResponse({ ok: true, data });
      } catch (e) {
        sendResponse({ ok: false, error: String((e && e.message) || e) });
      }
    })();
    return true; // async response
  });
})();
