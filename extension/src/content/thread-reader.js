// Scrapes the open thread pane (right-hand flexpane) into reply objects.
// Exposes globalThis.SlackerThread with helpers used by scraper.js.

(function () {
  const S = globalThis.SLACKER_SELECTORS;

  function parseChannelId() {
    // Slack route: /client/{TEAM_ID}/{CHANNEL_ID}[/thread/...]
    const m = location.pathname.match(/\/client\/[^/]+\/([^/]+)/);
    return m ? m[1] : "unknown";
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
    const channel_id = parseChannelId();
    const containers = pane.querySelectorAll(S.messageContainer);
    if (!containers.length) return null;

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
    return { channel_id, channel_name: channelName(), thread_ts, replies };
  }

  globalThis.SlackerThread = {
    parseChannelId,
    channelName,
    tsOf,
    senderOf,
    textOf,
    reactionsOf,
    scrapeThreadPane,
  };
})();
