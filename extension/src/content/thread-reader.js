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

  // Append attachment/block-kit text to a message's body so app/bot messages (GitHub, etc.) that
  // render their content in attachments are not ingested empty (#51). Deduped against the main text.
  function attachmentTextOf(container) {
    const parts = [];
    container.querySelectorAll(S.attachmentText).forEach((el) => {
      const t = (el.innerText || "").trim();
      if (t) parts.push(t);
    });
    return parts.join("\n").trim();
  }

  // File/snippet attachments on a message (#34). Metadata only — a real file has a download link or
  // a thumbnail; text-only attachments are left to attachmentTextOf.
  function filesOf(container) {
    const out = [];
    container.querySelectorAll(S.fileAttachment).forEach((el) => {
      const link = el.querySelector(S.fileLink);
      const img = el.querySelector("img");
      const url = link ? link.href || link.getAttribute("href") || "" : "";
      const thumb = img ? img.src || "" : "";
      if (!url && !thumb) return; // no bytes behind it — treat as text, not a file
      // The filename is not a visible text node on this build: prefer the container aria-label, then
      // the download link's aria-label ("Download X"), then the /download/{name} path, then a title.
      let name = (el.getAttribute("aria-label") || "").trim();
      if (!name && link) {
        name = (link.getAttribute("aria-label") || "").replace(/^Download\s+/i, "").trim();
      }
      if (!name && url) {
        const m = url.match(/\/download\/([^/?]+)/);
        if (m) name = decodeURIComponent(m[1]);
      }
      if (!name) {
        const t = el.querySelector(S.fileName);
        name = t ? (t.innerText || "").trim() : "";
      }
      out.push({
        name,
        url,
        mimetype: "",
        thumb_url: thumb,
        is_snippet: /snippet/i.test(el.className) || !!el.querySelector(S.fileSnippetMarker),
      });
    });
    return out;
  }

  function textOf(container) {
    const el = container.querySelector(S.textBody);
    const main = el ? el.innerText.trim() : "";
    const attach = attachmentTextOf(container);
    if (!attach) return main;
    if (!main) return attach; // app/bot message whose only content is the attachment (#51)
    return main.includes(attach) ? main : `${main}\n${attach}`;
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
        files: filesOf(c),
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
    filesOf,
    scrapeThreadPane,
  };
})();
