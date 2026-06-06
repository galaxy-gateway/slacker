// Write-as-user DOM actions (#23/#24). Performs send/reply/react/mark-read in the live Slack page
// when the daemon relays a `command` (already gated by the server-side write policy, #22). Each
// action is additionally **confirmed in-page** before it touches the DOM.
//
// FRAGILE: these mutate Slack's Quill editor / reaction UI. Selectors live in selectors.js; the
// submit mechanics here are best-effort and need verification against the live Slack web app.

(function () {
  const S = globalThis.SLACKER_SELECTORS;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function confirmAction(action, a) {
    // Server-authoritative bypass (#22): the daemon sets skip_confirm from the write policy.
    // When on, the gate already approved this write, so we skip the last in-page checkpoint.
    if (a.skip_confirm) return true;
    const c = a.channel || "this channel";
    switch (action) {
      case "send_message":
        return confirm(`Slacker — send to #${c} as you?\n\n${a.text}`);
      case "reply_in_thread":
        return confirm(`Slacker — reply in thread (#${c}) as you?\n\n${a.text}`);
      case "add_reaction":
        return confirm(`Slacker — react :${a.emoji}: in #${c} as you?`);
      case "mark_read":
        return confirm(`Slacker — mark #${c} read?`);
      default:
        return false;
    }
  }

  // Insert text into a Quill contenteditable so Slack's editor registers it.
  async function typeInto(editor, text) {
    editor.focus();
    document.execCommand("selectAll", false, null);
    document.execCommand("insertText", false, text);
    editor.dispatchEvent(new InputEvent("input", { bubbles: true }));
    await sleep(60);
  }

  function pressEnter(el) {
    for (const type of ["keydown", "keypress", "keyup"]) {
      el.dispatchEvent(
        new KeyboardEvent(type, {
          key: "Enter",
          code: "Enter",
          keyCode: 13,
          which: 13,
          bubbles: true,
          cancelable: true,
        })
      );
    }
  }

  // Find a composer; `scope` lets us target the thread pane vs the channel.
  function composerIn(scope) {
    return (scope || document).querySelector(S.composeBox);
  }

  async function submitText(scope, text) {
    const editor = composerIn(scope);
    if (!editor) throw new Error("compose box not found (is the channel/thread open?)");
    await typeInto(editor, text);
    await sleep(80);
    const sendBtn = (scope || document).querySelector(S.sendButton);
    if (sendBtn && !sendBtn.disabled) sendBtn.click();
    else pressEnter(editor);
    await sleep(120);
    return { submitted: true };
  }

  async function sendMessage(a) {
    return submitText(document, a.text);
  }

  async function replyInThread(a) {
    const pane = document.querySelector(S.threadPane);
    if (!pane) throw new Error("thread pane not open — open the thread first");
    return submitText(pane, a.text);
  }

  async function addReaction(a) {
    // Best-effort: open the message's reaction picker and pick by name. Highly UI-dependent.
    const btn = document.querySelector(S.addReactionButton);
    if (!btn) throw new Error("reaction button not found (hover the target message first)");
    btn.click();
    await sleep(300);
    const search = document.querySelector(S.emojiPickerSearch);
    if (!search) throw new Error("emoji picker did not open");
    search.focus();
    document.execCommand("insertText", false, a.emoji);
    await sleep(300);
    pressEnter(search);
    await sleep(120);
    return { reacted: a.emoji };
  }

  async function markRead(_a) {
    // Slack marks the focused channel read on Escape. Best-effort + unreliable.
    const list = document.querySelector(S.messageList) || document.body;
    list.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", code: "Escape", keyCode: 27, bubbles: true })
    );
    return { marked: true, note: "best-effort" };
  }

  const HANDLERS = {
    send_message: sendMessage,
    reply_in_thread: replyInThread,
    add_reaction: addReaction,
    mark_read: markRead,
  };

  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (!msg || msg.cmd !== "command") return; // not for us
    const { action, args } = msg;
    const handler = HANDLERS[action];
    if (!handler) {
      sendResponse({ ok: false, error: `unknown action: ${action}` });
      return; // sync
    }
    (async () => {
      try {
        if (!confirmAction(action, args || {})) {
          sendResponse({ ok: false, error: "user declined in-page confirmation" });
          return;
        }
        const data = await handler(args || {});
        sendResponse({ ok: true, data });
      } catch (e) {
        sendResponse({ ok: false, error: String((e && e.message) || e) });
      }
    })();
    return true; // async response
  });
})();
