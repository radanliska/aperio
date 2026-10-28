import { expect, test, type CDPSession, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';
import { cellAreaPoint, gridState, preferDensityMap, scrollerOf, waitGridComplete, type GridDebug } from './gridhelpers';

/**
 * Grid memory and smoothness at 50k indices / 200 nodes (the synthetic mock).
 * Optional: APERIO_E2E_CPU_THROTTLE=4 slows the CPU 4x (Chrome DevTools throttling) for a worst-case laptop.
 */

const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;

// A single main-thread stall above 50 ms from the machine itself (a background process, a
// compositor hiccup) shows up about once in ten runs. One retry absorbs that; a real regression
// fails every attempt. scripts/e2e.sh reports a retried pass as PASS* so it stays visible.
test.describe.configure({ retries: 1 });
const throttle = Number(process.env['APERIO_E2E_CPU_THROTTLE'] ?? '1');

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

interface Sweep {
  frames: number;
  p95: number;
  worst: number;
}

/** Scrolls one axis from start to end, one animation frame per step, and reports the frame times. */
async function sweep(page: Page, axis: 'x' | 'y', maxFrames: number): Promise<Sweep> {
  return scrollerOf(page).evaluate(
    async (el, args) => {
      const prop = args.axis === 'y' ? 'scrollTop' : 'scrollLeft';
      const max = args.axis === 'y' ? el.scrollHeight - el.clientHeight : el.scrollWidth - el.clientWidth;
      el[prop] = 0;
      await new Promise((r) => requestAnimationFrame(() => r(null)));
      const step = Math.max(max / args.maxFrames, 40);
      const deltas: number[] = [];
      let last = performance.now();
      while (el[prop] < max) {
        el[prop] = Math.min(max, el[prop] + step);
        await new Promise((r) => requestAnimationFrame(() => r(null)));
        const now = performance.now();
        deltas.push(now - last);
        last = now;
      }
      deltas.sort((a, b) => a - b);
      return {
        frames: deltas.length,
        p95: deltas[Math.floor(deltas.length * 0.95)] ?? 0,
        worst: deltas[deltas.length - 1] ?? 0,
      };
    },
    { axis, maxFrames },
  );
}

test('grid at 50k indices x 200 nodes: JS heap under 100 MB, no long tasks, held data under budget', async ({ page }) => {
  test.setTimeout(300_000);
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

  const requests: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/grid')) requests.push(r.url());
  });

  // ---- time to first paint of the grid ------------------------------------------------
  const t0 = Date.now();
  await preferDensityMap(page); // the Overview opens on the Cerebro-style "Shards" view by default
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const first = await waitGridComplete(page);
  const firstPaintMs = Date.now() - t0;
  expect(first.matched).toBeGreaterThan(40_000);
  const baseline = await heapUsed(client);
  const loadLong = await page.evaluate(() => (window as unknown as { __long: { duration: number }[] }).__long.map((t) => t.duration));
  await page.evaluate(() => ((window as unknown as { __long: unknown[] }).__long.length = 0));
  await page.evaluate(() => {
    const g = (window as unknown as { __apGrid: GridDebug }).__apGrid;
    g.stats.samples.length = 0;
    g.stats.maxMs = 0;
  });
  requests.length = 0;

  // ---- zoom in and out through every level ---------------------------------------------
  let maxTiles = 0;
  let maxCells = 0;
  let maxChunks = 0;
  const modes = new Set<string>();
  const slider = page.getByTestId('zoom-slider');
  for (const dir of [1, -1, 1, -1]) {
    for (let i = 0; i <= 20; i++) {
      const v = dir > 0 ? i * 50 : 1000 - i * 50;
      await slider.fill(String(v));
      await page.waitForTimeout(40);
      const s = await gridState(page);
      maxTiles = Math.max(maxTiles, s.heldTiles);
      maxCells = Math.max(maxCells, s.heldCells);
      maxChunks = Math.max(maxChunks, s.heldChunks);
      modes.add(s.mode);
    }
    await waitGridComplete(page);
  }
  const afterZoom = await heapUsed(client);

  // ---- pan across the whole matrix at several zoom levels --------------------------------
  const sweeps: string[] = [];
  let worstFrame = 0;
  let p95Max = 0;
  for (const v of [0, 250, 500, 750, 1000]) {
    await slider.fill(String(v));
    await waitGridComplete(page);
    const st = await gridState(page);
    for (const axis of ['y', 'x'] as const) {
      const r = await sweep(page, axis, 700);
      const s = await gridState(page);
      maxTiles = Math.max(maxTiles, s.heldTiles);
      maxCells = Math.max(maxCells, s.heldCells);
      maxChunks = Math.max(maxChunks, s.heldChunks);
      if (r.frames > 5) {
        worstFrame = Math.max(worstFrame, r.worst);
        p95Max = Math.max(p95Max, r.p95);
      }
      sweeps.push(`t=${(v / 1000).toFixed(2)} ${st.mode} K=${st.K} ${axis}: ${r.frames} frames, p95 ${r.p95.toFixed(1)} ms, worst ${r.worst.toFixed(1)} ms`);
    }
    await waitGridComplete(page);
  }
  const afterPan = await heapUsed(client);

  // ---- pinch/wheel zoom while panning (real wheel events) --------------------------------
  await slider.fill('300');
  await waitGridComplete(page);
  for (let i = 0; i < 40; i++) {
    const p = await cellAreaPoint(page, (i % 7) / 7 + 0.05, (i % 5) / 5 + 0.05);
    await page.mouse.move(p.x, p.y);
    await page.keyboard.down('Control');
    await page.mouse.wheel(0, i % 2 === 0 ? -40 : 40);
    await page.keyboard.up('Control');
    await page.mouse.wheel(0, 300);
    if (i % 8 === 0) await page.waitForTimeout(120);
  }
  await waitGridComplete(page);
  const finalHeap = await heapUsed(client);

  const stats = await page.evaluate(() => {
    const g = (window as unknown as { __apGrid: GridDebug }).__apGrid;
    const s = [...g.stats.samples].sort((a, b) => a - b);
    return { draws: g.stats.draws, p50: s[Math.floor(s.length * 0.5)] ?? 0, p95: s[Math.floor(s.length * 0.95)] ?? 0, max: s[s.length - 1] ?? 0, n: s.length };
  });
  const long = await page.evaluate(() => (window as unknown as { __long: { duration: number }[] }).__long.map((t) => t.duration));
  const worstLong = long.reduce((m, d) => Math.max(m, d), 0);
  const dom = await page.evaluate(() => document.querySelectorAll('*').length);
  const mb = (b: number) => (b / 1024 / 1024).toFixed(1);

  console.log(
    [
      `cpu throttle: ${throttle}x`,
      `time to first complete paint of the grid (goto -> all visible chunks drawn): ${firstPaintMs} ms`,
      `long tasks during page load: ${loadLong.length} (${loadLong.map((d) => d.toFixed(0)).join(', ')} ms)`,
      `JS heap: baseline ${mb(baseline)} MB, after 4 zoom sweeps ${mb(afterZoom)} MB, after panning the whole matrix at 5 zoom levels ${mb(afterPan)} MB, final ${mb(finalHeap)} MB`,
      `held data peak: ${maxTiles} tiles, ${maxCells} cells, ${maxChunks} chunks (budgets: 50000 tiles, 20000 cells)`,
      `modes seen: ${[...modes].join(', ')}`,
      ...sweeps,
      `frame time during pan sweeps: worst p95 ${p95Max.toFixed(1)} ms, worst frame ${worstFrame.toFixed(1)} ms`,
      `canvas draw cost (${stats.n} draws): p50 ${stats.p50.toFixed(2)} ms, p95 ${stats.p95.toFixed(2)} ms, max ${stats.max.toFixed(2)} ms`,
      `long tasks (>50 ms) during zoom/pan: ${long.length}, worst ${worstLong.toFixed(0)} ms`,
      `grid requests during zoom/pan: ${requests.length}`,
      `DOM nodes: ${dom}`,
    ].join('\n'),
  );
  await page.screenshot({ path: 'e2e/screenshots/grid-after-perf.png' });

  expect(baseline).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(afterZoom).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(afterPan).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(finalHeap).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(maxTiles).toBeLessThanOrEqual(50_000);
  expect(maxCells).toBeLessThanOrEqual(20_000);
  expect(modes.has('aggregate') && modes.has('slice')).toBe(true);
  if (throttle <= 1) expect(worstLong).toBeLessThan(50);
});
