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
    // The top-nav search is a button that opens a modal — click it, then find the modal's input.
    let input = document.querySelector(S.searchInput);
    if (!input) {
      const trigger = document.querySelector(S.searchTrigger);
      if (!trigger) {
        if (H) H.miss("search", S.searchTrigger);
        throw new Error("search button not found (selector stale — see selectors.js)");
      }
      trigger.click();
      for (let i = 0; i < 20 && !input; i++) {
        await sleep(150);
        input = document.querySelector(S.searchInput);
      }
    }
    if (!input) {
      if (H) H.miss("search", S.searchInput);
      throw new Error("search input not found after opening search (selector stale)");
    }
    if (H) H.ok("search");

    input.focus();
    await sleep(150);
    // Set the value through the native setter so Slack's React input registers it.
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value");
    if (setter && setter.set) setter.set.call(input, query);
    else input.value = query;
    input.dispatchEvent(new InputEvent("input", { bubbles: true }));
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
    const results = rows.slice(0, limit).map(rowToResult).filter((r) => r.ts || r.text);
    return { query, count: results.length, results };
  }

  globalThis.SlackerSearch = { run };
})();
