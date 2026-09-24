/**
 * Auto refresh of views that fetch their own data (detail pages, cluster settings).
 *
 * Runs `fn` every `refreshMs` (the interval selector of the top bar; 0 = off, only manual
 * refreshes) and whenever the cluster context reports that data changed (`onInvalidate`: manual
 * "Refresh now", a new snapshot version, a change event). Calls closer together than `minGapMs`
 * are dropped, so a burst of events never turns into a burst of requests. Hidden tabs do not poll.
 * Returns the stop function; call it inside `$effect` so `refreshMs` is tracked:
 *
 *   $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), reload));
 */
export function followRefresh(
  refreshMs: number,
  subscribe: (hook: () => void) => () => void,
  fn: () => void,
  minGapMs = 2000,
): () => void {
  let last = 0;
  const run = () => {
    if (typeof document !== 'undefined' && document.hidden) return;
    const now = Date.now();
    if (now - last < minGap(minGapMs)) return;
    last = now;
    fn();
  };
  const unsubscribe = subscribe(run);
  const timer = refreshMs > 0 ? setInterval(run, refreshMs) : undefined;
  return () => {
    unsubscribe();
    if (timer !== undefined) clearInterval(timer);
  };
}

function minGap(ms: number): number {
  return Math.max(0, ms);
}
