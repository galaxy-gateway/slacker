// FRAGILE SURFACE — every Slack DOM selector lives here.
// When Slack ships a UI change and scraping breaks, this is the ONE file to edit.
// These target the Slack web client's `data-qa` hooks, which are more stable than class names.

const SLACKER_SELECTORS = {
  // The scrollable list that holds rendered messages in a channel or thread.
  // NOTE: the sidebar (channels/DMs) renders the SAME virtual-list class, so a bare
  // `querySelector` can grab the wrong one. Scope to `messagePane` (below) when you need the
  // channel's scroller specifically — backfill.js does this.
  messageList: '.c-virtual_list__scroll_container, [data-qa="slack_kit_list"]',

  // The primary message pane (the center column), used to scope the scroller away from the
  // sidebar's virtual list. Slack wraps the channel view in one of these.
  messagePane:
    '[data-qa="message_pane"], [data-qa="slack_kit_scrollbar"], .p-workspace__primary_view_body, .p-message_pane',

  // A single message row (a "container" wraps gutter + content).
  messageContainer: '[data-qa="message_container"]',

  // Within a message container:
  sender: '[data-qa="message_sender_name"], .c-message__sender_button',
  // Slack stamps the unix ts (with microseconds) on the timestamp link as data-ts.
  timestampLink: 'a.c-timestamp, [data-qa="message_timestamp"]',
  timestampTsAttr: 'data-ts',
  textBody: '[data-qa="message-text"], .c-message__message_blocks, .p-rich_text_section',
  // App/bot messages (e.g. GitHub) put their content in attachment / block-kit blocks, not the main
  // message text — capture it so those rows are not ingested empty (#51). Best-effort; verify live.
  attachmentText:
    '.c-message_attachment__text, [data-qa="message_attachment_body"], [data-qa="block-kit-renderer"], .p-block_kit_renderer__block',
  // File/snippet attachments (#34). One element per file; the filename lives in the container's
  // aria-label / the download link, not a text node (see thread-reader.filesOf).
  fileAttachment:
    '[data-qa="message_file_container"], .c-file_gallery__message_file, .c-pillow_file_container, [data-qa="file_attachment"]',
  fileName: '[data-qa="file_title"], .c-file__title, .p-file_name',
  fileLink: 'a[data-qa="download_action"], a[href*="files.slack.com"], a[href*="/download/"]',
  fileSnippetMarker: '[data-qa="file_snippet"], .c-file_container--snippet, .p-file_snippet',

  // Reactions
  reactionBar: '[data-qa="reactions_list"], .c-reaction_bar',
  reactionPill: '[data-qa="reaction"], .c-reaction',
  reactionEmojiNameAttr: 'data-stringify-emoji', // e.g. ":thumbsup:"
  reactionCount: '.c-reaction__count',

  // Thread pane (right-hand "flexpane")
  threadPane: '[data-qa="threads_flexpane"], [data-qa="flexpane__content"]',
  threadRootTsAttr: 'data-thread-ts',
  // The "N replies" reply bar on a root message — clicked to open its thread pane for headless
  // re-scrape (#32). Best-effort; verify against live Slack.
  threadReplyBar:
    '[data-qa="reply_bar_view_thread"], [data-qa="thread_message_reply_bar"], [data-qa="reply_bar"], .c-message__reply_bar, .p-threads_view_load_newer',
  // The hover-toolbar "Reply in thread" button on a message that has NO replies yet — clicked to
  // START a thread (open the pane) so reply_in_thread can post the first reply. The toolbar mounts
  // on hover; target it by data-qa first, then aria-label as a class-name-proof fallback. Verify
  // against live Slack — this is one of the most UI-fragile selectors.
  startThreadButton:
    '[data-qa="start_thread"], [data-qa="reply_in_thread"], [data-qa="message_actions__reply_in_thread"], button[aria-label="Reply in thread"], button[aria-label^="Reply in thread"], button[data-qa="reply"]',
  // Container that holds the hover action buttons; used to hunt the start-thread button when it
  // mounts outside the message row.
  messageActions: '[data-qa="message_actions"], .c-message_actions__group, .c-message_actions__container',

  // Channel header — used to derive the current channel name/id.
  channelHeaderName: '[data-qa="channel_name"], .p-view_header__channel_title',

  // --- Threads page (aggregated all-threads view) ---
  // The view mounts at /client/{TEAM} with NO channel slot in the URL, so detection is DOM-based.
  threadsView: '[data-qa="threads_view"], #threads_view',
  // Every virtual-list row in the Threads view. Row ids encode the thread:
  //   threads_view_heading-{CID}-{ROOT_TS}     header (channel name link)
  //   threads_view_root-{CID}-{ROOT_TS}        root message row
  //   threads_view_load_older-{CID}-{ROOT_TS}  Show-N-more-replies row
  //   threads_view_{CID}-{ROOT_TS}-{REPLY_TS}  one reply row
  //   threads_view_footer-{CID}-{ROOT_TS}      reply composer row
  threadsViewItem: '[data-qa="virtual-list-item"][id^="threads_view"]',
  // The Show-N-more-replies click target inside a load_older row. NOT a <button> — it is a
  // cursor-pointer div keyed data-qa=load_older_message (verified live).
  threadsViewLoadOlder:
    '[data-qa="virtual-list-item"][id^="threads_view_load_older"] [data-qa="load_older_message"], [data-qa="virtual-list-item"][id^="threads_view_load_older"] button',
  // Sidebar "Threads" nav item — clicked to client-side navigate to the Threads view.
  sidebarThreadsNav: '[data-qa="channel_sidebar_vall_threads"]',
  // Best-effort expander for truncated message text ("Show more") inside a rendered row.
  messageShowMore:
    '[data-qa="message_show_more"], button[data-qa="show_more"], .c-message__show_more, button[aria-label^="Show more" i]',

  // Org-wide search (#48) — drive Slack's own search + scrape results. Best-effort; verify live.
  // The top-nav search is a BUTTON that opens a search modal; click it, then type in the modal input.
  // The search field is now a Quill contenteditable (data-qa=texty_input, aria-label=Query), NOT an
  // <input> — see search.js, which inserts text via execCommand rather than the value setter. Other
  // texty_input editors exist (message/reply composers); the search one is keyed by aria-label=Query.
  searchTrigger: '[data-qa="top_nav_search"], button.p-top_nav__search',
  searchInput:
    '[data-qa="texty_input"][aria-label="Query" i], .c-search_modal [data-qa="texty_input"], .c-search_modal input, [data-qa="search_input"], [data-qa="jumper-input"], .p-search_autocomplete__input input, input[aria-label*="Search" i], input[data-qa="search-input"]',
  // A result row in the search view. Distinct DOM from channel messages; reuses the message helpers
  // best-effort for sender/text/permalink.
  searchResultRow:
    '[data-qa="search_message"], [data-qa="search-result"], .c-search_message, [data-qa="message_container"]',
  searchResultsView: '[data-qa="search_view"], [data-qa="search_results"], .p-search_page',
  // The per-row Show more button — Slack collapses long results and does not put the full text in
  // the DOM until this is clicked. search.js clicks all of these before scraping.
  searchResultExpand: '[data-qa="search_expand"]',

  // Sidebar channel target (#47) — clicked to client-side navigate without a full reload (so the
  // content script + MutationObserver survive between rotator stops). There is no <a href>: the
  // channel id lives on the virtual-list item (data-item-key / id) and the inner row
  // (data-qa-channel-sidebar-channel-id); the name lives on the name span's data-qa. Built per id.
  sidebarChannelById: (id) =>
    `[data-qa-channel-sidebar-channel-id="${id}"], [data-item-key="${id}"]`,
  // The name span's data-qa encodes the channel name: channel_sidebar_name_{name}.
  sidebarChannelByName: (name) => `[data-qa="channel_sidebar_name_${name}"]`,
  // Every sidebar row, for a name-text fallback when neither id nor name-data-qa matches.
  sidebarChannelRow: '[data-qa="virtual-list-item"][role="treeitem"], [role="treeitem"], .p-channel_sidebar__channel',
  // The inner clickable element that actually triggers Slack's client-side navigation.
  sidebarChannelClickable: '[data-qa="channel-sidebar-channel"]',
  // Slack routes are /client/{TEAM}/{CHANNEL}; we parse channel id from the URL.

  // --- write actions (#23/#24) — the most fragile selectors; verify on real Slack ---
  // The Quill contenteditable message input. Channel composer vs thread composer are the same
  // class; we scope the thread one under `threadPane`.
  composeBox: '.ql-editor[contenteditable="true"]',
  sendButton: '[data-qa="texty_send_button"]',
  addReactionButton: '[data-qa="add_reaction"], [data-qa="reaction_add"]',
  emojiPickerSearch: '[data-qa="emoji_picker_search_input"], .p-emoji_picker__filter input',
};

if (typeof globalThis !== "undefined") {
  globalThis.SLACKER_SELECTORS = SLACKER_SELECTORS;
}
