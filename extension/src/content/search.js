// Org-wide search (#48). Drives Slack web's OWN search box (no API/token) and scrapes the result
// rows — finds messages across the org, not just what Slacker already ingested. Invoked via the
// command relay (daemon -> SW -> actions.js -> here). FRAGILE: the search UI is a distinct surface;
// selectors live in selectors.js. Reports selector misses via SlackerHealth (#64).
//
// Side effect: running a search changes what the active tab is showing.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;
  const H = globalThis.SlackerHealth;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  // The top-nav search button opens on the pointer/mouse event sequence, NOT on a bare click event,
  // so element.click() (which fires only `click`) never opens it. Dispatch the full sequence the
  // way a real pointer would. Verified live: .click() => modal stays closed, this => modal opens.
  function realClick(el) {
    const opts = { bubbles: true, cancelable: true, view: window };
    for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) {
      const Ctor = type.startsWith("pointer") && window.PointerEvent ? PointerEvent : MouseEvent;
      el.dispatchEvent(new Ctor(type, opts));
    }
  }

  // Slack opens search with Cmd/Ctrl+G even when the top-nav button is hidden (narrow layouts,
  // huddles, etc.). Best-effort fallback: synthetic key events are isTrusted=false, so Slack's
  // global handler may ignore them — the trigger click stays primary.
  function openViaShortcut() {
    const onMac = /Mac|iP(hone|ad|od)/.test(navigator.platform || navigator.userAgent || "");
    const mods = onMac ? { metaKey: true } : { ctrlKey: true };
    for (const type of ["keydown", "keyup"]) {
      document.dispatchEvent(
        new KeyboardEvent(type, { key: "g", code: "KeyG", keyCode: 71, which: 71, bubbles: true, ...mods })
      );
    }
  }

  function rowToResult(row) {
    const link = row.querySelector(S.timestampLink);
    const href = (link && link.getAttribute("href")) || "";
    const m = href.match(/\/archives\/([CGD][A-Z0-9]+)/);
    return {
      channel: m ? m[1] : "",
      ts: (link && link.getAttribute(S.timestampTsAttr)) || "",
      user: T.senderOf(row),
      text: T.textOf(row),
      permalink: href,
    };
  }

  async function run(query, limit) {
    limit = limit || 20;
    // The top-nav search is a button that TOGGLES a modal (data-qa=texty_input, aria-label=Query).
    // Because it toggles, a single click can close an already-open modal instead of opening one —
    // and on the /search results view the field is absent until the trigger is clicked. So we can't
    // assume a pre-existing input is the live one: click the trigger to (re)open, poll, and if the
    // field still isn't there, click once more to recover from a toggle that closed it.
    let input = document.querySelector(S.searchInput);
    const trigger = document.querySelector(S.searchTrigger);
    if (!input) {
      // Open via the button (with a toggle-recovery retry); if the button is absent, fall back to
      // the Cmd/Ctrl+G shortcut so a hidden trigger does not become a hard failure.
      for (let attempt = 0; attempt < 2 && !input; attempt++) {
        if (trigger) realClick(trigger);
        else openViaShortcut();
        for (let i = 0; i < 14 && !input; i++) {
          await sleep(150);
          input = document.querySelector(S.searchInput);
        }
      }
      if (!input && trigger) {
        // Button click toggled but never surfaced the field — last resort, try the shortcut.
        openViaShortcut();
        for (let i = 0; i < 14 && !input; i++) {
          await sleep(150);
          input = document.querySelector(S.searchInput);
        }
      }
    }
    if (!input) {
      if (H) H.miss("search", trigger ? S.searchInput : S.searchTrigger);
      throw new Error(
        trigger
          ? "search input not found after opening search (selector stale)"
          : "search button not found and Cmd/Ctrl+G fallback failed (selector stale — see selectors.js)"
      );
    }
    if (H) H.ok("search");

    input.focus();
    await sleep(150);
    const isInput = input.tagName === "INPUT" || input.tagName === "TEXTAREA";
    if (isInput) {
      // Native <input>: set the value through the native setter so React registers it.
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value");
      if (setter && setter.set) setter.set.call(input, query);
      else input.value = query;
      input.dispatchEvent(new InputEvent("input", { bubbles: true }));
    } else {
      // Slack's search is now a Quill contenteditable (data-qa=texty_input). The value setter does
      // not apply; insert text via execCommand so Quill's own input handling fires. Clear first.
      const sel = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(input);
      sel.removeAllRanges();
      sel.addRange(range);
      document.execCommand("insertText", false, query);
      input.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: query }));
    }
    await sleep(150);
    for (const type of ["keydown", "keypress", "keyup"]) {
      input.dispatchEvent(
        new KeyboardEvent(type, { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true })
      );
    }

    // Wait for result rows to render.
    let rows = [];
    for (let i = 0; i < 40; i++) {
      await sleep(300);
      rows = Array.from(document.querySelectorAll(S.searchResultRow));
      if (rows.length) break;
    }
    // Slack collapses long results and only puts the full text in the DOM once expanded — click
    // every Show more before scraping so we capture untruncated text.
    const expanders = document.querySelectorAll(S.searchResultExpand);
    expanders.forEach((b) => b.click());
    if (expanders.length) {
      await sleep(400);
      rows = Array.from(document.querySelectorAll(S.searchResultRow));
    }
    const results = rows.slice(0, limit).map(rowToResult).filter((r) => r.ts || r.text);
    return { query, count: results.length, results };
  }

  globalThis.SlackerSearch = { run };
})();
