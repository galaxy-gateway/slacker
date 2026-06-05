// MutationObserver-driven scraper. Watches the channel message list, parses new/changed
// messages + reactions, dedupes in-page, and forwards normalized objects to the service
// worker, which owns the WebSocket to the Rust daemon.

(function () {
  const P = globalThis.SLACKER_PROTOCOL;
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;

  // Per-tab dedupe: key = `${channel_id}:${ts}` (and reaction signature) -> true.
  const seenMessages = new Set();
  const seenReactions = new Set();

  function send(payload) {
    try {
      chrome.runtime.sendMessage(payload);
    } catch (e) {
      // Service worker may be asleep; it will pull on next wake. Non-fatal.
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
    const ts = T.tsOf(container);
    if (!ts) return null;
    const channel_id = T.parseChannelId();
    return {
      channel_id,
      channel_name: T.channelName(),
      ts,
      user: T.senderOf(container),
      text: T.textOf(container),
      thread_ts: null, // root-list messages; thread replies come via thread pane
      permalink: permalinkFor(channel_id, ts),
      reactions: T.reactionsOf(container),
    };
  }

  function emitMessage(container) {
    const msg = parseMessage(container);
    if (!msg) return;
    const key = `${msg.channel_id}:${msg.ts}`;
    if (!seenMessages.has(key)) {
      seenMessages.add(key);
      send({ type: P.MESSAGE, data: msg });
    }
    // Reactions can change after a message is first seen — emit on signature change.
    for (const r of msg.reactions) {
      const rkey = `${msg.channel_id}:${msg.ts}:${r.emoji}:${r.count}`;
      if (!seenReactions.has(rkey)) {
        seenReactions.add(rkey);
        send({
          type: P.REACTION,
          data: {
            channel_id: msg.channel_id,
            ts: msg.ts,
            emoji: r.emoji,
            count: r.count,
          },
        });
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

  function emitThreadIfOpen() {
    const thread = T.scrapeThreadPane();
    if (thread) send({ type: P.THREAD, data: thread });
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
    observer.observe(document.body, { childList: true, subtree: true });
    initialScan();
    // Announce presence so the daemon can label the workspace/user.
    send({
      type: P.HELLO,
      data: {
        workspace: location.host,
        user: document.title || "",
        url: location.href,
      },
    });
  }

  if (document.readyState === "complete" || document.readyState === "interactive") {
    start();
  } else {
    window.addEventListener("DOMContentLoaded", start);
  }
})();
