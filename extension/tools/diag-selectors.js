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
  console.log("messagePane resolves:", !!document.querySelector(sel.messagePane));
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
})();
