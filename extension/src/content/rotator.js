// Channel/thread rotator (#47). The service worker drives ONE dedicated background Slack tab
// through a watch-list on a timer; this content script performs the in-page navigation for each
// stop. We deliberately use Slack's own client-side routing (clicking a sidebar channel link) so
// the MutationObserver + content scripts survive between stops — a full reload would tear them down.
// The existing scraper.js captures whatever renders during the dwell; thread capture rides the
// separate scrape_thread path (#32). No new ingest path here.
//
// READ-STATE CAVEAT: navigating into a channel marks it read in Slack. The rotator is therefore
// off by default and opt-in (popup), with the side effect documented.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function currentChannelId() {
    const m = location.pathname.match(/\/client\/[^/]+\/([^/]+)/);
    return m ? m[1] : null;
  }

  // Resolve the sidebar link to click for a watch-list stop. Matches by channel id first (C…/G…/D…),
  // then falls back to matching a sidebar row by visible name text (so users can list names too).
  function findSidebarLink(stop) {
    const id = stop.channel_id || "";
    if (/^[CGD][A-Z0-9]+$/.test(id) && typeof S.sidebarChannelLink === "function") {
      const el = document.querySelector(S.sidebarChannelLink(id));
      if (el) return el.closest("a,[role=link],[role=button],[role=treeitem]") || el;
    }
    const name = (stop.name || stop.channel_id || "").replace(/^#/, "").toLowerCase();
    if (name) {
      for (const row of document.querySelectorAll(S.sidebarChannelRow)) {
        if ((row.textContent || "").trim().toLowerCase().includes(name)) {
          return row.closest("a,[role=link],[role=button],[role=treeitem]") || row;
        }
      }
    }
    return null;
  }

  async function navigateTo(stop) {
    if (currentChannelId() === stop.channel_id) return true;
    const link = findSidebarLink(stop);
    if (!link) return false;
    link.click();
    // Wait for Slack's router to swap the route (client-side, no reload).
    for (let i = 0; i < 20; i++) {
      await sleep(300);
      if (currentChannelId() === stop.channel_id) return true;
    }
    // Name-based stops may land on a channel whose id we did not know — accept any route change.
    return !!currentChannelId() && currentChannelId() !== stop.from;
  }

  function report(stop, phase) {
    chrome.storage.local.set({
      slackerRotatorLast: {
        channel_id: stop.channel_id,
        name: stop.name || stop.channel_id,
        phase,
      },
    });
  }

  async function rotateTo(stop, dwellMs) {
    report(stop, "navigating");
    const ok = await navigateTo(stop);
    if (!ok) {
      report(stop, "nav-failed");
      return;
    }
    // Dwell so the virtual list renders and scraper.js ingests the window.
    report(stop, "dwelling");
    await sleep(dwellMs || 8000);
    report(stop, "done");
  }

  chrome.runtime.onMessage.addListener((msg) => {
    if (msg && msg.cmd === "rotateTo" && msg.stop) {
      rotateTo(msg.stop, msg.dwellMs);
    }
  });
})();
