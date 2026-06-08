// Scrapes the open thread pane (right-hand flexpane) into reply objects.
// Exposes globalThis.SlackerThread with helpers used by scraper.js.

(function () {
  const S = globalThis.SLACKER_SELECTORS;

  function realChannelId(id) {
    // Slack channel/group/DM ids: C…/G…/D…. Aggregated views (threads, activity, later) put a word
    // like "threads" in the route slot instead, which must NOT be treated as a channel.
    return /^[CGD][A-Z0-9]+$/.test(id || "");
  }

  function parseChannelId() {
    // Slack route: /client/{TEAM_ID}/{CHANNEL_ID}[/thread/...]
    const m = location.pathname.match(/\/client\/[^/]+\/([^/]+)/);
    return m ? m[1] : "unknown";
  }

  // The channel a message belongs to, taken from its OWN permalink (the timestamp link points at
  // /archives/{CHANNEL}/p{TS}). This is correct even in aggregated views (the Threads pane shows
  // messages from many channels), where the page URL has no source channel. Falls back to the URL
  // only when that is a real channel id, else null.
  function channelOf(container) {
    const link = container.querySelector(S.timestampLink);
    const href = link && link.getAttribute("href");
    const m = href && href.match(/\/archives\/([CGD][A-Z0-9]+)/);
    if (m) return m[1];
    const id = parseChannelId();
    return realChannelId(id) ? id : null;
  }

  function channelName() {
    const el = document.querySelector(S.channelHeaderName);
    return el ? el.textContent.trim() : "";
  }

  function tsOf(container) {
    const link = container.querySelector(S.timestampLink);
    if (link && link.getAttribute(S.timestampTsAttr)) {
      return link.getAttribute(S.timestampTsAttr);
    }
    // Fallback: containers often carry an id like "message-list_169..."
    return container.id || null;
  }

  function senderOf(container) {
    const el = container.querySelector(S.sender);
    return el ? el.textContent.trim() : "";
  }

  function textOf(container) {
    const el = container.querySelector(S.textBody);
    return el ? el.innerText.trim() : "";
  }

  function reactionsOf(container) {
    const out = [];
    container.querySelectorAll(S.reactionPill).forEach((pill) => {
      const emoji =
        pill.getAttribute(S.reactionEmojiNameAttr) ||
        (pill.querySelector("[data-stringify-emoji]") || {}).getAttribute?.(
          S.reactionEmojiNameAttr
        ) ||
        "";
      const countEl = pill.querySelector(S.reactionCount);
      const count = countEl ? parseInt(countEl.textContent.trim(), 10) || 1 : 1;
      if (emoji) out.push({ emoji: emoji.replace(/:/g, ""), count });
    });
    return out;
  }

  // Returns { channel_id, channel_name, thread_ts, replies: [...] } or null if no pane open.
  function scrapeThreadPane() {
    const pane = document.querySelector(S.threadPane);
    if (!pane) return null;
    const containers = pane.querySelectorAll(S.messageContainer);
    if (!containers.length) return null;

    // Attribute the thread to its real source channel via the messages' permalinks, not the page
    // URL — in the aggregated Threads view the URL is /client/TEAM/threads, not the channel (#47).
    let channel_id = null;
    for (const c of containers) {
      const cid = channelOf(c);
      if (cid) {
        channel_id = cid;
        break;
      }
    }
    if (!channel_id) return null; // can't trust attribution — drop rather than mis-file

    const replies = [];
    containers.forEach((c) => {
      const ts = tsOf(c);
      if (!ts) return;
      replies.push({
        ts,
        user: senderOf(c),
        text: textOf(c),
        reactions: reactionsOf(c),
      });
    });
    if (!replies.length) return null;
    const thread_ts = replies[0].ts; // root reply is first in the pane
    // Only trust the header name when it actually names this channel (real channel route).
    const channel_name = realChannelId(parseChannelId()) ? channelName() : "";
    return { channel_id, channel_name, thread_ts, replies };
  }

  globalThis.SlackerThread = {
    parseChannelId,
    channelOf,
    realChannelId,
    channelName,
    tsOf,
    senderOf,
    textOf,
    reactionsOf,
    scrapeThreadPane,
  };
})();
