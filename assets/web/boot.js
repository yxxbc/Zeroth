/* Runs before the stylesheet so motion and language classes never flash. */
(function () {
  var root = document.documentElement;
  root.classList.add("js");
  /* If site.js never finishes — a 404, a parse error, a blocked script — the
     reveal styles would leave the copy at opacity 0 forever. site.js sets
     data-boot="ok" when it has wired everything; this timer is the only thing
     that can notice it did not. */
  window.setTimeout(function () {
    if (root.dataset.boot !== "ok") root.dataset.boot = "failed";
  }, 3000);
  var saved = null;
  try {
    saved = localStorage.getItem("zeroth-lang");
  } catch (e) {}
  var nav = (navigator.languages && navigator.languages[0]) || navigator.language || "zh";
  var lang = saved === "en" || saved === "zh" ? saved : /^zh\b/i.test(nav) ? "zh" : "en";
  root.dataset.lang = lang;
  root.lang = lang === "en" ? "en" : "zh-CN";
})();
