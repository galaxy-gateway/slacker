// Search-field probe (#48). Paste into the Slack tab console (copy from this file, not a terminal).
// Clicks the top-nav search to open the modal, then logs every candidate text field so we can fix
// the searchInput selector. Reports tag / data-qa / aria-label / role / class for each.
(function () {
  const btn = document.querySelector('[data-qa="top_nav_search"], button.p-top_nav__search');
  console.log("search trigger found:", !!btn);
  if (btn) btn.click();
  setTimeout(function () {
    const sel = 'input, textarea, [contenteditable="true"], [data-qa*="search" i], [data-qa="texty_input"], [role="textbox"]';
    const fields = Array.prototype.slice.call(document.querySelectorAll(sel));
    console.log("candidate fields after opening search:", fields.length);
    fields.forEach(function (f, i) {
      console.log(
        i,
        f.tagName,
        "data-qa=" + f.getAttribute("data-qa"),
        "aria-label=" + f.getAttribute("aria-label"),
        "role=" + f.getAttribute("role"),
        "class=" + String(f.className).slice(0, 50)
      );
    });
  }, 1300);
})();
