import { expect, test, type CDPSession, type Page } from '@playwright/test';
import { login, SCALE_NODES } from './helpers';
import { cards, matrixScroller, matrixState, openMatrix, waitMatrix } from './overviewhelpers';

/**
 * Smoothness and memory of the Cerebro-style Overview at 50k indices / 200 nodes (the mock):
 * 200 node rows x 40 index columns (a 4800 px wide window gives the maximum page), vertical
 * scrolling through every row, 40 page changes. Budgets: JS heap < 100 MB, no long task > 50 ms,
 * p95 frame <= 20 ms while scrolling. APERIO_E2E_CPU_THROTTLE=4 repeats it with a 4x slower CPU.
 */
const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;
const throttle = Number(process.env['APERIO_E2E_CPU_THROTTLE'] ?? '1');

// One stall from the machine itself (a background process, a compositor hiccup) shows up now and
// then; a retry absorbs it, a real regression fails every attempt (scripts/e2e.sh prints PASS*).
test.describe.configure({ retries: 1 });

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

async function longTasks(page: Page): Promise<number[]> {
  return page.evaluate(() => (window as unknown as { __long: { duration: number }[] }).__long.map((t) => t.duration));
}

const pct = (sorted: number[], p: number) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))] ?? 0;

/** Scrolls the matrix from top to bottom, one animation frame per step, and reports the frame times. */
async function sweepRows(page: Page, frames: number): Promise<{ frames: number; p50: number; p95: number; worst: number }> {
  return matrixScroller(page).evaluate(async (el, n) => {
    const max = el.scrollHeight - el.clientHeight;
    el.scrollTop = 0;
    await new Promise((r) => requestAnimationFrame(() => r(null)));
    const step = Math.max(max / n, 20);
    const deltas: number[] = [];
    let last = performance.now();
    while (el.scrollTop < max) {
      el.scrollTop = Math.min(max, el.scrollTop + step);
      await new Promise((r) => requestAnimationFrame(() => r(null)));
      const now = performance.now();
      deltas.push(now - last);
      last = now;
    }
    deltas.sort((a, b) => a - b);
    const at = (p: number) => deltas[Math.min(deltas.length - 1, Math.floor(deltas.length * p))] ?? 0;
    return { frames: deltas.length, p50: at(0.5), p95: at(0.95), worst: deltas[deltas.length - 1] ?? 0 };
  }, frames);
}

/** Clicks `page-next` `n` times; for each, the time until the new page is on screen and painted. */
async function pageChanges(page: Page, n: number): Promise<number[]> {
  return page.evaluate(async (count) => {
    const w = window as unknown as { __apOverview: { state: () => { modelOffset: number | null; size: number; loading: boolean } } };
    const times: number[] = [];
    for (let i = 0; i < count; i++) {
      const before = w.__apOverview.state();
      const want = (before.modelOffset ?? 0) + before.size;
      const t0 = performance.now();
      (document.querySelector('[data-testid="page-next"]') as HTMLButtonElement).click();
      await new Promise<void>((resolve) => {
        const check = () => {
          const s = w.__apOverview.state();
          if (s.modelOffset === want && !s.loading) requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
          else setTimeout(check, 0);
        };
        check();
      });
      times.push(performance.now() - t0);
      await new Promise((r) => setTimeout(r, 30));
    }
    return times;
  }, n);
}

test('overview at 50k indices x 200 nodes x 40 columns: heap, long tasks, scrolling frames, page changes', async ({ page }) => {
  test.setTimeout(240_000);
  await page.setViewportSize({ width: 4800, height: 1000 });
  await page.addInitScript(() => {
    const w = window as unknown as { __long: { start: number; duration: number }[] };
    w.__long = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.__long.push({ start: e.startTime, duration: e.duration });
    }).observe({ type: 'longtask', buffered: true });
  });
  await login(page);
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');
  if (throttle > 1) await client.send('Emulation.setCPUThrottlingRate', { rate: throttle });

  // ---- first page --------------------------------------------------------------------------
  const t0 = Date.now();
  const first = await openMatrix(page);
  const firstMs = Date.now() - t0;
  expect(first.size).toBe(40);
  expect(first.rows).toBe(SCALE_NODES + 1);
  expect(first.matched).toBeGreaterThan(40_000);
  expect(await cards(page).count()).toBe(40);
  const baseline = await heapUsed(client);
  const loadLong = await longTasks(page);
  await page.evaluate(() => ((window as unknown as { __long: unknown[] }).__long.length = 0));

  // ---- vertical scrolling through all 201 rows, several times -----------------------------------
  const sweeps = [];
  let maxSquares = 0;
  let maxRendered = 0;
  for (let i = 0; i < 4; i++) {
    sweeps.push(await sweepRows(page, 400));
    const s = await matrixState(page);
    maxSquares = Math.max(maxSquares, s.squares);
    maxRendered = Math.max(maxRendered, s.renderedRows);
  }
  const afterScroll = await heapUsed(client);
  const scrollLong = await longTasks(page);
  await page.evaluate(() => ((window as unknown as { __long: unknown[] }).__long.length = 0));

  // ---- page changes ----------------------------------------------------------------------------------
  await matrixScroller(page).evaluate((el) => (el.scrollTop = 0));
  const times = await pageChanges(page, 40);
  await waitMatrix(page);
  const sortedTimes = [...times].sort((a, b) => a - b);
  const serverMs = await page.evaluate(() => (window as unknown as { __apOverview: { stats: { samples: number[] } } }).__apOverview.stats.samples.slice(-40));
  const afterPaging = await heapUsed(client);
  const pagingLong = await longTasks(page);

  // ---- a sweep over the page we ended on (squares from other regions of the cluster) -----------------
  const last = await sweepRows(page, 400);
  const lastLong = await longTasks(page);
  const heapEnd = await heapUsed(client);

  const worstFrame = Math.max(...sweeps.map((s) => s.worst), last.worst);
  const p95 = Math.max(...sweeps.map((s) => s.p95), last.p95);
  const mb = (b: number) => (b / 1024 / 1024).toFixed(1);
  console.log(`overview first page (goto -> 40 cards drawn): ${firstMs} ms`);
  console.log(`overview JS heap: ${mb(baseline)} MB after load, ${mb(afterScroll)} MB after 4 full scrolls, ${mb(afterPaging)} MB after 40 page changes, ${mb(heapEnd)} MB at the end`);
  console.log(
    `overview frame time while scrolling 201 rows x 40 columns (${sweeps[0]!.frames} frames per sweep, ${throttle}x CPU): p50 ${sweeps[0]!.p50.toFixed(1)} ms, p95 ${p95.toFixed(1)} ms, worst ${worstFrame.toFixed(1)} ms; DOM at most ${maxRendered} node rows and ${maxSquares} squares`,
  );
  console.log(
    `overview page change (click -> new page painted): p50 ${pct(sortedTimes, 0.5).toFixed(0)} ms, p95 ${pct(sortedTimes, 0.95).toFixed(0)} ms, max ${sortedTimes[sortedTimes.length - 1]!.toFixed(0)} ms; request + decode p50 ${pct([...serverMs].sort((a, b) => a - b), 0.5).toFixed(0)} ms (40 changes)`,
  );
  const all = [...loadLong, ...scrollLong, ...pagingLong, ...lastLong];
  console.log(`overview long tasks (>50 ms): ${all.length}${all.length > 0 ? ` (${all.map((d) => d.toFixed(0)).join(', ')} ms)` : ''}`);

  expect(Math.max(baseline, afterScroll, afterPaging, heapEnd)).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(all.filter((d) => d > 50)).toEqual([]);
  expect(maxRendered).toBeLessThan(45);
  expect(p95).toBeLessThanOrEqual(20 * Math.max(1, throttle / 2));
  expect(sortedTimes[sortedTimes.length - 1]!).toBeLessThan(400 * throttle);
  await page.screenshot({ path: 'e2e/screenshots/overview-perf-40-columns.png' });
});
