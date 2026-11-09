/**
 * What the canvas and the code editor need from the theme: whether the page is dark right now and
 * a notice when that changes. It reads the `data-theme` attribute of the root element (written by
 * the theme store), so it works without importing the store.
 */

const ATTR = 'data-theme';

function osPrefersDark(): boolean {
  try {
    return typeof matchMedia === 'function' && matchMedia('(prefers-color-scheme: dark)').matches;
  } catch {
    return false;
  }
}

/** True while the dark theme is in force (the OS setting when no theme was applied yet). */
export function isDark(): boolean {
  const t = typeof document === 'undefined' ? null : document.documentElement.getAttribute(ATTR);
  return t === 'dark' ? true : t === 'light' ? false : osPrefersDark();
}

/** Calls `cb` when the effective theme changes. Returns the function that stops watching. */
export function watchTheme(cb: () => void): () => void {
  if (typeof MutationObserver === 'undefined' || typeof document === 'undefined') return () => {};
  const obs = new MutationObserver(cb);
  obs.observe(document.documentElement, { attributes: true, attributeFilter: [ATTR] });
  return () => obs.disconnect();
}
