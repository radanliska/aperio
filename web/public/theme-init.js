// Sets <html data-theme> before the first paint so there is no flash of the wrong theme.
// Same rules as web/src/lib/theme.ts (effectiveChoice, resolveTheme) and the same storage keys:
// the user's own choice, else the last server default this browser saw, else the OS setting.
(function () {
  var choice = 'system';
  try {
    var user = localStorage.getItem('ap.theme');
    var def = localStorage.getItem('ap.theme.default');
    var ok = function (v) {
      return v === 'system' || v === 'light' || v === 'dark';
    };
    choice = ok(user) ? user : ok(def) ? def : 'system';
  } catch (e) {
    // storage blocked: follow the OS
  }
  var dark = choice === 'dark';
  if (choice === 'system') {
    try {
      dark = window.matchMedia('(prefers-color-scheme: dark)').matches;
    } catch (e) {
      dark = false;
    }
  }
  document.documentElement.setAttribute('data-theme', dark ? 'dark' : 'light');
})();
