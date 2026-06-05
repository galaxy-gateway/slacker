// FRAGILE SURFACE — every Slack DOM selector lives here.
// When Slack ships a UI change and scraping breaks, this is the ONE file to edit.
// These target the Slack web client's `data-qa` hooks, which are more stable than class names.

const SLACKER_SELECTORS = {
  // The scrollable list that holds rendered messages in a channel or thread.
  messageList: '.c-virtual_list__scroll_container, [data-qa="slack_kit_list"]',

  // A single message row (a "container" wraps gutter + content).
  messageContainer: '[data-qa="message_container"]',

  // Within a message container:
  sender: '[data-qa="message_sender_name"], .c-message__sender_button',
  // Slack stamps the unix ts (with microseconds) on the timestamp link as data-ts.
  timestampLink: 'a.c-timestamp, [data-qa="message_timestamp"]',
  timestampTsAttr: 'data-ts',
  textBody: '[data-qa="message-text"], .c-message__message_blocks, .p-rich_text_section',

  // Reactions
  reactionBar: '[data-qa="reactions_list"], .c-reaction_bar',
  reactionPill: '[data-qa="reaction"], .c-reaction',
  reactionEmojiNameAttr: 'data-stringify-emoji', // e.g. ":thumbsup:"
  reactionCount: '.c-reaction__count',

  // Thread pane (right-hand "flexpane")
  threadPane: '[data-qa="threads_flexpane"], [data-qa="flexpane__content"]',
  threadRootTsAttr: 'data-thread-ts',

  // Channel header — used to derive the current channel name/id.
  channelHeaderName: '[data-qa="channel_name"], .p-view_header__channel_title',
  // Slack routes are /client/{TEAM}/{CHANNEL}; we parse channel id from the URL.
};

if (typeof globalThis !== "undefined") {
  globalThis.SLACKER_SELECTORS = SLACKER_SELECTORS;
}
