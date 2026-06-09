// Inline thread actions (#58/#65). One Slacker control in the open thread pane: shows the thread's
// current governance state (watched / muted / excluded) and offers toggles for each plus Forget.
// State comes from the daemon (query_thread_state -> thread_state); actions go through the popup
// data_action path. Local only — never touches Slack.
//
// FRAGILE: injects into Slack's flexpane. Selectors live in selectors.js; re-injected by an observer
// since Slack re-renders the pane. Reports selector misses via SlackerHealth (#64).

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const T = globalThis.SlackerThread;
  const H = globalThis.SlackerHealth;

  function ctx() {
    const t = T.scrapeThreadPane();
    return t && t.thread_ts ? { channel_id: t.channel_id, thread_ts: t.thread_ts } : null;
  }

  function dataAction(action, args) {
    try {
      chrome.runtime.sendMessage({ cmd: "dataAction", action, args });
    } catch (e) {
      /* SW asleep */
    }
  }

  function queryState(c) {
    try {
      chrome.runtime.sendMessage({ cmd: "queryThreadState", channel_id: c.channel_id, thread_ts: c.thread_ts });
    } catch (e) {
      /* SW asleep */
    }
  }

  let host = null;
  let btn = null;
  let menu = null;
  let current = null; // { channel_id, thread_ts }
  let flags = { muted: false, excluded: false, subscribed: false };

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

  function renderButton() {
    const chips = [];
    if (flags.subscribed) chips.push("👁");
    if (flags.muted) chips.push("🔇");
    if (flags.excluded) chips.push("🚫");
    btn.textContent = "Slacker " + (chips.length ? chips.join(" ") : "⋯");
    btn.title =
      "Slacker — " +
      [
        flags.subscribed ? "watched" : null,
        flags.muted ? "muted" : null,
        flags.excluded ? "excluded" : null,
      ]
        .filter(Boolean)
        .join(", ") || "Slacker thread actions";
  }

  function flash(msg) {
    btn.textContent = "Slacker — " + msg;
    setTimeout(renderButton, 1200);
  }

  // Build menu items reflecting current state (toggle labels). Each action re-queries after a beat.
  function buildMenu() {
    menu.innerHTML = "";
    const act = (label, action, extra) =>
      menu.appendChild(
        menuItem(label, () => {
          const x = ctx() || current;
          dataAction(action, Object.assign({ scope: "thread", channel_id: x.channel_id, id: x.thread_ts }, extra));
          menu.style.display = "none";
          setTimeout(() => queryState(x), 400);
        })
      );

    act(flags.subscribed ? "Unwatch thread" : "Watch thread", "set_subscribed", { subscribed: !flags.subscribed });
    act(flags.excluded ? "Include in context" : "Exclude from context", "set_visibility", {
      excluded: !flags.excluded,
    });
    act(flags.muted ? "Unmute thread" : "Mute thread", "set_mute", { muted: !flags.muted });
    menu.appendChild(
      menuItem("Forget & mute thread", () => {
        const x = ctx() || current;
        if (window.confirm("Delete this thread's stored data and stop collecting it? This cannot be undone.")) {
          dataAction("forget", { scope: "thread", channel_id: x.channel_id, id: x.thread_ts });
          flash("forgotten");
          setTimeout(() => queryState(x), 400);
        }
        menu.style.display = "none";
      })
    );
  }

  function ensureHost(pane) {
    if (host && host.isConnected) return;
    host = document.createElement("div");
    host.className = "slacker-inline-actions";
    host.style.cssText = "position:absolute;top:10px;right:92px;z-index:40;";

    btn = document.createElement("button");
    btn.style.cssText =
      "font:11px/1 -apple-system,system-ui,sans-serif;background:#1d1c1d;color:#fff;border:0;" +
      "border-radius:10px;padding:4px 9px;cursor:pointer;opacity:.85;";

    menu = document.createElement("div");
    menu.style.cssText =
      "display:none;position:absolute;right:0;top:26px;background:#fff;color:#111;border:1px solid #ddd;" +
      "border-radius:6px;box-shadow:0 2px 10px rgba(0,0,0,.22);min-width:150px;overflow:hidden;" +
      "font:12px/1.3 -apple-system,system-ui,sans-serif;";

    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      menu.style.display = menu.style.display === "none" ? "block" : "none";
      if (current) queryState(current); // refresh state when opening
    });
    document.addEventListener("click", () => (menu.style.display = "none"));

    host.appendChild(btn);
    host.appendChild(menu);
    if (getComputedStyle(pane).position === "static") pane.style.position = "relative";
    pane.appendChild(host);
    buildMenu();
    renderButton();
  }

  function inject() {
    const pane = document.querySelector(S.threadPane);
    if (!pane) return;
    const c = ctx();
    if (!c) {
      if (H && pane.querySelectorAll(S.messageContainer).length > 0) {
        H.miss("inline-actions", "thread pane unparseable");
      }
      return;
    }
    if (H) H.ok("inline-actions");

    const changed = !current || current.thread_ts !== c.thread_ts || current.channel_id !== c.channel_id;
    if (changed) {
      current = c;
      flags = { muted: false, excluded: false, subscribed: false };
    }
    ensureHost(pane);
    if (changed) {
      buildMenu();
      renderButton();
      queryState(c);
    }
  }

  chrome.runtime.onMessage.addListener((msg) => {
    if (
      msg &&
      msg.cmd === "threadState" &&
      msg.data &&
      current &&
      msg.data.channel_id === current.channel_id &&
      msg.data.thread_ts === current.thread_ts
    ) {
      flags = { muted: !!msg.data.muted, excluded: !!msg.data.excluded, subscribed: !!msg.data.subscribed };
      renderButton();
      buildMenu();
    }
  });

  const observer = new MutationObserver(() => inject());
  observer.observe(document.body, { childList: true, subtree: true });
  setInterval(inject, 1500);
})();
