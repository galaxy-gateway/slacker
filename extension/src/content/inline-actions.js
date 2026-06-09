// Inline thread actions (#58). Injects ONE small Slacker control into the open thread pane with
// Mute / Exclude / Forget for that thread — the in-pane button, without per-message injection (far
// less re-render churn). Governance goes through the popup path: a dataAction message to the service
// worker, which sends a data_action frame to the daemon (#57). Local only — never touches Slack.
//
// FRAGILE: this injects into Slack's flexpane. The thread-pane selector lives in selectors.js; the
// button is re-injected by a MutationObserver since Slack re-renders the pane.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;

  function ctx() {
    const t = T.scrapeThreadPane();
    return t && t.thread_ts ? { channel_id: t.channel_id, thread_ts: t.thread_ts } : null;
  }

  function dataAction(action, args) {
    try {
      chrome.runtime.sendMessage({ cmd: "dataAction", action, args });
    } catch (e) {
      /* SW asleep; it will reconnect */
    }
  }

  function menuItem(label, onClick) {
    const a = document.createElement("div");
    a.textContent = label;
    a.style.cssText = "padding:7px 11px;cursor:pointer;white-space:nowrap;";
    a.addEventListener("mouseenter", () => (a.style.background = "#f3f3f3"));
    a.addEventListener("mouseleave", () => (a.style.background = ""));
    a.addEventListener("click", (e) => {
      e.stopPropagation();
      onClick();
    });
    return a;
  }

  function inject() {
    const pane = document.querySelector(S.threadPane);
    if (!pane || pane.querySelector(".slacker-inline-actions")) return;
    const c = ctx();
    if (!c) {
      // Pane has messages but we couldn't parse a thread → selectors stale (#64). Empty pane
      // (mid-render) is not a failure.
      if (globalThis.SlackerHealth && pane.querySelectorAll(S.messageContainer).length > 0) {
        globalThis.SlackerHealth.miss("inline-actions", "thread pane unparseable");
      }
      return;
    }
    if (globalThis.SlackerHealth) globalThis.SlackerHealth.ok("inline-actions");

    const host = document.createElement("div");
    host.className = "slacker-inline-actions";
    host.style.cssText = "position:absolute;top:10px;right:92px;z-index:40;";

    const btn = document.createElement("button");
    btn.textContent = "Slacker ⋯";
    btn.style.cssText =
      "font:11px/1 -apple-system,system-ui,sans-serif;background:#1d1c1d;color:#fff;border:0;" +
      "border-radius:10px;padding:4px 9px;cursor:pointer;opacity:.85;";

    const menu = document.createElement("div");
    menu.style.cssText =
      "display:none;position:absolute;right:0;top:26px;background:#fff;color:#111;border:1px solid #ddd;" +
      "border-radius:6px;box-shadow:0 2px 10px rgba(0,0,0,.22);min-width:130px;overflow:hidden;" +
      "font:12px/1.3 -apple-system,system-ui,sans-serif;";

    const flash = (msg) => {
      btn.textContent = "Slacker — " + msg;
      setTimeout(() => (btn.textContent = "Slacker ⋯"), 1200);
    };
    // Re-read the thread context at click time — the pane may have switched threads.
    menu.appendChild(
      menuItem("Watch thread", () => {
        const x = ctx() || c;
        dataAction("set_subscribed", { scope: "thread", channel_id: x.channel_id, id: x.thread_ts, subscribed: true });
        menu.style.display = "none";
        flash("watching");
      })
    );
    menu.appendChild(
      menuItem("Include in context", () => {
        const x = ctx() || c;
        dataAction("set_visibility", { scope: "thread", channel_id: x.channel_id, id: x.thread_ts, excluded: false });
        menu.style.display = "none";
        flash("included");
      })
    );
    menu.appendChild(
      menuItem("Mute thread", () => {
        const x = ctx() || c;
        dataAction("set_mute", { scope: "thread", channel_id: x.channel_id, id: x.thread_ts, muted: true });
        menu.style.display = "none";
        flash("muted");
      })
    );
    menu.appendChild(
      menuItem("Exclude thread", () => {
        const x = ctx() || c;
        dataAction("set_visibility", { scope: "thread", channel_id: x.channel_id, id: x.thread_ts, excluded: true });
        menu.style.display = "none";
        flash("excluded");
      })
    );
    menu.appendChild(
      menuItem("Forget & mute thread", () => {
        const x = ctx() || c;
        if (window.confirm("Delete this thread's stored data and stop collecting it? This cannot be undone.")) {
          dataAction("forget", { scope: "thread", channel_id: x.channel_id, id: x.thread_ts });
          flash("forgotten");
        }
        menu.style.display = "none";
      })
    );

    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      menu.style.display = menu.style.display === "none" ? "block" : "none";
    });
    document.addEventListener("click", () => (menu.style.display = "none"));

    host.appendChild(btn);
    host.appendChild(menu);
    if (getComputedStyle(pane).position === "static") pane.style.position = "relative";
    pane.appendChild(host);
  }

  const observer = new MutationObserver(() => inject());
  observer.observe(document.body, { childList: true, subtree: true });
  setInterval(inject, 1500); // safety net for Slack re-renders that drop our node
})();
