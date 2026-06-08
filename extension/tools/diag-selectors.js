// Slacker selector diagnostic. Paste into the Slack tab DevTools console (Cmd+Opt+J).
// If the console says "allow pasting", type that first, then paste this.
// Copy from THIS FILE (your editor), not from a terminal — terminals can swap ASCII quotes
// for smart quotes, which throws "Invalid or unexpected token".
(function () {
  var sel = {
    messageList: '.c-virtual_list__scroll_container, [data-qa="slack_kit_list"]',
    messagePane:
      '[data-qa="message_pane"], [data-qa="slack_kit_scrollbar"], .p-workspace__primary_view_body, .p-message_pane',
    messageContainer: '[data-qa="message_container"]',
  };
  console.log("route:", location.pathname);
  // Channel attribution (#47): the message's own permalink should carry /archives/{CHANNEL}/.
  var firstTs = document.querySelector('a.c-timestamp, [data-qa="message_timestamp"]');
  console.log("sample timestamp href:", firstTs && firstTs.getAttribute("href"));
  console.log("messagePane resolves:", !!document.querySelector(sel.messagePane));
  // Files + attachment text (#34/#51): counts across the rendered view, to confirm the selectors.
  console.log(
    "file attachments:",
    document.querySelectorAll(
      '[data-qa="message_file_container"], .c-file_gallery__message_file, .c-pillow_file_container, [data-qa="file_attachment"]'
    ).length,
    "| attachment-text blocks:",
    document.querySelectorAll(
      '.c-message_attachment__text, [data-qa="message_attachment_body"], [data-qa="block-kit-renderer"], .p-block_kit_renderer__block'
    ).length
  );
  console.log("message_container count (whole doc):", document.querySelectorAll(sel.messageContainer).length);
  var lists = document.querySelectorAll(sel.messageList);
  console.log("virtual lists matched:", lists.length);
  Array.prototype.forEach.call(lists, function (el, i) {
    console.log(
      "list[" + i + "]",
      "scrollH=" + el.scrollHeight,
      "clientH=" + el.clientHeight,
      "scrollable=" + (el.scrollHeight > el.clientHeight + 1),
      "msgs=" + el.querySelectorAll(sel.messageContainer).length,
      "class=" + String(el.className).slice(0, 50)
    );
  });

  // --- replicate backfill.js findScroller() and test-drive it ---
  function scrollableUp(el) {
    var n = el;
    while (n && n !== document.body) {
      if (n.scrollHeight > n.clientHeight + 1) {
        var oy = getComputedStyle(n).overflowY;
        if (oy === "auto" || oy === "scroll") return n;
      }
      n = n.parentElement;
    }
    return null;
  }
  var inner = null;
  Array.prototype.some.call(lists, function (el) {
    if (el.querySelector(sel.messageContainer)) {
      inner = el;
      return true;
    }
    return false;
  });
  var scroller =
    inner && inner.scrollHeight > inner.clientHeight + 1
      ? inner
      : inner
        ? scrollableUp(inner.parentElement)
        : null;
  if (!scroller) {
    console.log("RESOLVED SCROLLER: none (backfill would report no message list)");
    return;
  }
  console.log(
    "RESOLVED SCROLLER:",
    "tag=" + scroller.tagName,
    "class=" + String(scroller.className).slice(0, 60),
    "scrollH=" + scroller.scrollHeight,
    "clientH=" + scroller.clientHeight,
    "scrollTop=" + scroller.scrollTop
  );

  // --- rotator (#47): sidebar channel-link probe ---
  // Reports how many sidebar rows are found and a sample of their hrefs, so the sidebarChannelLink
  // selector can be tuned. Replace SAMPLE_ID with a channel id from the route above to test directly.
  var SAMPLE_ID = (location.pathname.match(/\/client\/[^/]+\/([^/]+)/) || [])[1] || "";
  var rows = document.querySelectorAll(
    '[data-qa^="channel-sidebar-channel"], [role="treeitem"], .p-channel_sidebar__channel'
  );
  console.log("sidebar rows matched:", rows.length);
  console.log(
    "current-channel link by id:",
    !!document.querySelector(
      '[data-qa="channel-sidebar-channel-' +
        SAMPLE_ID +
        '"], [data-qa="channel_sidebar_name_' +
        SAMPLE_ID +
        '"], a[href$="/' +
        SAMPLE_ID +
        '"]'
    )
  );
  Array.prototype.slice.call(rows, 0, 3).forEach(function (row, i) {
    var a = row.closest("a") || row.querySelector("a");
    console.log("sidebar[" + i + "]", "text=" + (row.textContent || "").trim().slice(0, 24), "href=" + (a && a.getAttribute("href")));
  });
  var before = scroller.scrollTop;
  scroller.scrollTop = Math.max(0, before - 400);
  setTimeout(function () {
    console.log(
      "TEST SCROLL:",
      "before=" + before,
      "after=" + scroller.scrollTop,
      scroller.scrollTop !== before ? "MOVED (drivable)" : "DID NOT MOVE (wrong element)"
    );
  }, 100);
})();
