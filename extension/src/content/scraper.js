// MutationObserver-driven scraper. Watches the channel message list, parses new/changed
// messages + reactions, dedupes in-page, and forwards normalized objects to the service
// worker, which owns the WebSocket to the Rust daemon.

(function () {
  const P = globalThis.SLACKER_PROTOCOL;
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;

  // Passive scraping runs in EVERY tab: we capture whatever the user manually views, including
  // their main tab (#tab-roles). What is confined to a designated background tab is *automatic
  // navigation* (the rotator) — handled in the service worker — not this passive capture.

  // Per-tab dedupe: key = `${channel_id}:${ts}` (and reaction signature) -> true.
  const seenMessages = new Set();
  const seenReactions = new Set();
  // Thread dedupe (#52): thread_ts -> last emitted content signature. Opening a thread fires a
  // burst of DOM mutations; without this, each tick re-sends the entire thread.
  const seenThreadSig = new Map();
  let threadEmitTimer = null;

  function send(payload) {
    try {
      chrome.runtime.sendMessage(payload);
      return true;
    } catch (e) {
      // Context invalidated / no receiver. Return false so the caller does NOT mark the message
      // seen — the periodic re-scan sweep (see start()) will retry it on a later tick.
      return false;
    }
  }

  function permalinkFor(channel_id, ts) {
    // Best-effort web permalink; daemon stores as-is.
    const teamMatch = location.pathname.match(/\/client\/([^/]+)\//);
    const team = teamMatch ? teamMatch[1] : "";
    const p = ts ? `p${ts.replace(".", "")}` : "";
    return `https://app.slack.com/client/${team}/${channel_id}/${p}`;
  }

  function parseMessage(container) {
    // The aggregated Threads page is owned by threads-page.js, which groups its rows into THREAD
    // frames with the right thread_ts. Parsing them here would emit replies as fake roots
    // (thread_ts: null) — skip the whole surface.
    if (container.closest(S.threadsView)) return null;
    const ts = T.tsOf(container);
    if (!ts) return null;
    // Attribute to the message's own channel (from its permalink), not the page URL — aggregated
    // views (Threads/Activity) show messages from many channels (#47). Refuse to file under a
    // non-channel route ("threads", "activity", …): drop rather than invent a bogus channel.
    const urlId = T.parseChannelId();
    const channel_id = T.channelOf(container) || (T.realChannelId(urlId) ? urlId : null);
    if (!channel_id) return null;
    // The header names the channel only when we are actually viewing it; in aggregated views it
    // reads e.g. "Threads", which must not be pinned onto a real channel id.
    const channel_name = T.realChannelId(urlId) ? T.channelName() : "";
    return {
      channel_id,
      channel_name,
      ts,
      user: T.senderOf(container),
      text: T.textOf(container),
      thread_ts: null, // root-list messages; thread replies come via thread pane
      permalink: permalinkFor(channel_id, ts),
      reactions: T.reactionsOf(container),
      files: T.filesOf(container),
    };
  }

  function emitMessage(container) {
    const msg = parseMessage(container);
    if (!msg) return;
    const key = `${msg.channel_id}:${msg.ts}`;
    if (!seenMessages.has(key)) {
      // Mark seen only if the frame actually went out. A dropped send stays unmarked so the
      // periodic re-scan sweep re-emits it, instead of being deduped into permanent loss.
      if (send({ type: P.MESSAGE, data: msg })) seenMessages.add(key);
    }
    // Reactions can change after a message is first seen — emit on signature change.
    for (const r of msg.reactions) {
      const rkey = `${msg.channel_id}:${msg.ts}:${r.emoji}:${r.count}`;
      if (!seenReactions.has(rkey)) {
        const ok = send({
          type: P.REACTION,
          data: {
            channel_id: msg.channel_id,
            ts: msg.ts,
            emoji: r.emoji,
            count: r.count,
          },
        });
        if (ok) seenReactions.add(rkey);
      }
    }
  }

  function scanContainer(root) {
    const list = root.matches?.(S.messageContainer)
      ? [root]
      : root.querySelectorAll
        ? root.querySelectorAll(S.messageContainer)
        : [];
    list.forEach(emitMessage);
  }

  // Content fingerprint of an open thread: reply count + each reply's ts, text (edit-sensitive),
  // and reactions. Changes iff something a downstream read would care about changed.
  function threadSignature(thread) {
    const parts = thread.replies.map((r) => {
      const rx = (r.reactions || []).map((x) => `${x.emoji}x${x.count}`).join(",");
      return `${r.ts}|${r.text}|${rx}`;
    });
    return `${thread.replies.length}#${parts.join("~")}`;
  }

  // Scrape the open thread pane and emit it ONLY if its content changed since the last emit for
  // that thread. Deduped by signature so a new reply/reaction/edit emits exactly once (#52).
  function doEmitThread() {
    const thread = T.scrapeThreadPane();
    if (!thread) return;
    const sig = threadSignature(thread);
    if (seenThreadSig.get(thread.thread_ts) === sig) return; // unchanged — skip
    seenThreadSig.set(thread.thread_ts, sig);
    send({ type: P.THREAD, data: thread });
  }

  function emitThreadIfOpen() {
    // Trailing debounce: coalesce the mutation burst from one thread open into a single scrape
    // after the pane settles, instead of re-sending on every tick.
    if (threadEmitTimer) clearTimeout(threadEmitTimer);
    threadEmitTimer = setTimeout(doEmitThread, 200);
  }

  // Selector-break detection (#40): if a channel view clearly rendered (message list present,
  // non-trivial content) but we parse zero message containers, our selectors are likely stale
  // after a Slack UI change. Surface it instead of silently capturing nothing.
  let healthState = null; // 'ok' | 'broken' | null (inconclusive)
  function setHealth(state) {
    if (state === healthState) return;
    healthState = state;
    try {
      chrome.runtime.sendMessage({ cmd: "selectorHealth", state: state || "ok", url: location.href });
    } catch (e) {
      /* SW asleep; next tick retries */
    }
    if (state === "broken") {
      console.warn(
        "Slacker: message list present but 0 messages parsed — selectors may be broken by a " +
          "Slack update. See docs/troubleshooting.md (edit content/selectors.js)."
      );
    }
  }
  function checkSelectorHealth() {
    // Only real conversations have message containers. Slack channel/group/DM ids are C…/G…/D…;
    // special routes (threads, activity, drafts, unreads, …) share the /client/{TEAM}/{X} shape but
    // render no message list — leave the badge as-is rather than flipping it.
    const m = location.pathname.match(/\/client\/[^/]+\/([^/]+)/);
    const onChannel = m && /^[CGD][A-Z0-9]+$/.test(m[1]);
    if (!onChannel) return;
    // Count document-wide: any parsed message means scraping works. Earlier we scoped this to a
    // resolved "message pane", but that selector can match a wrapper that does NOT contain the
    // rows (e.g. a scrollbar element), reporting 0 and pinning the badge red on a healthy page.
    const containers = document.querySelectorAll(S.messageContainer).length;
    if (containers > 0) {
      setHealth("ok");
      return;
    }
    // Zero parsed — only "broken" if a message list actually rendered with real height (otherwise
    // the channel is just mid-load or genuinely empty, which is not a selector failure).
    let rendered = false;
    for (const el of document.querySelectorAll(S.messageList)) {
      if (el.scrollHeight > 400) {
        rendered = true;
        break;
      }
    }
    setHealth(rendered ? "broken" : null);
  }

  // Initial sweep of whatever is already rendered.
  function initialScan() {
    document.querySelectorAll(S.messageContainer).forEach(emitMessage);
    emitThreadIfOpen();
  }

  const observer = new MutationObserver((mutations) => {
    for (const m of mutations) {
      m.addedNodes.forEach((n) => {
        if (n.nodeType === 1) scanContainer(n);
      });
      // Reaction/text edits show up as characterData/childList on existing nodes.
      if (m.type === "childList" && m.target.nodeType === 1) {
        const c = m.target.closest?.(S.messageContainer);
        if (c) emitMessage(c);
      }
    }
    emitThreadIfOpen();
  });

  function start() {
    // Load marker: prove which build is actually injected. If you don't see this (with the right
    // version) in the Slack tab console after reloading, the new code is NOT loaded — reload the
    // extension at chrome://extensions, then hard-reload the Slack tab.
    try {
      console.log("Slacker content scripts loaded v" + chrome.runtime.getManifest().version);
    } catch (e) {
      /* ignore */
    }
    observer.observe(document.body, { childList: true, subtree: true });
    initialScan();
    // Periodic re-scan sweep. The MutationObserver watches childList/subtree only, so it misses
    // the case where a message row already exists but its `data-ts` lands later as an ATTRIBUTE —
    // e.g. a message we just posted ourselves, which renders optimistically with no ts and only
    // gets one on server-confirm. Such a row parses null first (never marked seen), so a cheap
    // re-sweep (deduped by seenMessages) re-emits it once the ts appears. Also recovers any frame
    // dropped while the service worker was briefly asleep.
    setInterval(() => {
      document.querySelectorAll(S.messageContainer).forEach(emitMessage);
      emitThreadIfOpen();
    }, 3000);
    // Re-check selector health periodically (page is virtualized; give it time to render).
    setInterval(checkSelectorHealth, 5000);
    setTimeout(checkSelectorHealth, 2000);
    // Announce presence so the daemon can label the workspace/user.
    send({
      type: P.HELLO,
      data: {
        workspace: location.host,
        user: document.title || "",
        url: location.href,
        protocol_version: P.VERSION,
      },
    });
  }

  if (document.readyState === "complete" || document.readyState === "interactive") {
    start();
  } else {
    window.addEventListener("DOMContentLoaded", start);
  }
})();
