// UI health bus (#64). A shared reporter so any injected UI element that cannot find its Slack
// anchor surfaces instead of failing silently. Components call SlackerHealth.miss(component, selector)
// when a critical selector returns nothing, and SlackerHealth.ok(component) when it recovers. Misses
// are mirrored to chrome.storage (slackerUiHealth), badge the toolbar icon, and show in the bottom
// status bar. Loaded before the components that use it.

(function () {
  const state = {}; // component -> { selector, count, at }
  let flushTimer = null;

  function flush() {
    try {
      chrome.storage.local.set({ slackerUiHealth: state });
      chrome.runtime.sendMessage({ cmd: "uiHealth", broken: Object.keys(state).length > 0 }, () =>
        void chrome.runtime.lastError
      );
    } catch (e) {
      /* SW asleep; next miss retries */
    }
  }

  function miss(component, selector) {
    const prev = state[component];
    state[component] = {
      selector: String(selector || ""),
      count: (prev ? prev.count : 0) + 1,
      at: Date.now(),
    };
    if (!flushTimer) flushTimer = setTimeout(() => ((flushTimer = null), flush()), 1000);
  }

  function ok(component) {
    if (state[component]) {
      delete state[component];
      flush();
    }
  }

  globalThis.SlackerHealth = { miss, ok };
})();
