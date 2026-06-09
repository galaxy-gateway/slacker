// UI health bus (#64). A shared reporter so any injected UI element that cannot find its Slack
// anchor surfaces instead of failing silently. Components call SlackerHealth.miss(component, selector)
// when a critical selector returns nothing, and SlackerHealth.ok(component) when it recovers. Misses
// are mirrored to chrome.storage (slackerUiHealth), badge the toolbar icon, and show in the bottom
// status bar. Loaded before the components that use it.

(function () {
  const state = {}; // component -> { selector, count, at }
  let flushTimer = null;

  // Rehydrate from storage on load. state is per-page-load in memory; without this a miss persisted
  // in a previous session would survive forever, because a later ok() (e.g. the selector recovered
  // after a fix) sees an empty state and never deletes the stale chrome.storage entry the badge and
  // status bar read from. Merge without clobbering any miss/ok already recorded this load.
  try {
    chrome.storage.local.get("slackerUiHealth", (r) => {
      if (chrome.runtime.lastError) return;
      const saved = (r && r.slackerUiHealth) || {};
      for (const k of Object.keys(saved)) if (!(k in state)) state[k] = saved[k];
    });
  } catch (e) {
    /* storage unavailable; start empty */
  }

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
