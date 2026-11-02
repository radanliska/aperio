import { expect, test, type CDPSession, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';
import { gridState, openGrid, scrollerOf, waitGridComplete } from './gridhelpers';

/**
 * Node-type filter on the density map at 50k indices x 200 nodes (backlog item 16): JS heap under
 * 100 MB, no long task above 50 ms while roles are toggled, the map is zoomed and panned, and the
 * server answers a role-narrowed grid request about as fast as an unfiltered one. Needs the
 * pristine synthetic mock (scripts/e2e.sh group `node-type-perf`). Read only.
 */
const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;
// One main-thread stall above 50 ms from the machine itself shows up now and then; a real
// regression fails every attempt (scripts/e2e.sh reports a retried pass as PASS*).
test.describe.configure({ retries: 1 });

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

/** Median and worst of `n` requests of `path` (no cache), in ms, measured in the page. */
async function latency(page: Page, path: string, n: number): Promise<{ p50: number; worst: number; bytes: number }> {
  return page.evaluate(
    async ({ path, n }) => {
      const times: number[] = [];
      let bytes = 0;
      for (let i = 0; i < n; i++) {
        const t0 = performance.now();
        const r = await fetch(path, { cache: 'no-store', credentials: 'same-origin' });
        const body = await r.arrayBuffer();
        times.push(performance.now() - t0);
        bytes = body.byteLength;
      }
      times.sort((a, b) => a - b);
      return { p50: times[Math.floor(times.length / 2)]!, worst: times[times.length - 1]!, bytes };
    },
    { path, n },
  );
}

test('role filter on the density map at 50k x 200: heap, long tasks, and grid latency', async ({ page }) => {
  test.setTimeout(240_000);
  await page.addInitScript(() => {
    const w = window as unknown as { __long: number[] };
    w.__long = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.__long.push(e.duration);
    }).observe({ type: 'longtask', buffered: true });
  });
  await login(page);
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');
  await openGrid(page);
  expect((await gridState(page)).matched).toBeGreaterThan(40_000);
  await page.evaluate(() => ((window as unknown as { __long: number[] }).__long.length = 0));

  // ---- server latency: slice and aggregate, with and without a role filter -----------------
  const base = `./api/c/${CLUSTER}/grid`;
  const cases: Array<[string, string]> = [
    ['slice, no filter', `${base}?limit=100`],
    ['slice, role=warm', `${base}?limit=100&role=warm`],
    ['slice, role=warm, all rows', `${base}?limit=100&role=warm&show_empty_rows=true`],
    ['aggregate K=250, no filter', `${base}?bucket=250&limit=200`],
    ['aggregate K=250, role=warm', `${base}?bucket=250&limit=200&role=warm`],
    ['aggregate K=250, role=hot,warm,cold', `${base}?bucket=250&limit=200&role=hot,warm,cold`],
    ['aggregate K=250, role=warm, node_bucket=4', `${base}?bucket=250&limit=200&role=warm&node_bucket=4`],
  ];
  const lat: Record<string, { p50: number; worst: number; bytes: number }> = {};
  for (const [name, path] of cases) {
    await latency(page, path, 3); // warm up
    lat[name] = await latency(page, path, 15);
  }

  // ---- UI: toggle roles, zoom, pan ----------------------------------------------------------------
  const roleBtn = (name: string) => page.locator(`[data-testid="grid-view"] [data-testid="role-filter"] [data-role="${name}"]`);
  const slider = page.getByTestId('zoom-slider');
  const frames: string[] = [];
  const t0 = Date.now();
  for (const roles of [['warm'], ['cold'], ['hot'], ['warm', 'cold']]) {
    for (const r of roles) await roleBtn(r).click();
    await waitGridComplete(page);
    for (const v of [0, 300, 1000, 600]) {
      await slider.fill(String(v));
      await waitGridComplete(page);
    }
    for (const axis of ['y', 'x'] as const) {
      const r = await scrollerOf(page).evaluate(async (el, a) => {
        const prop = a === 'y' ? 'scrollTop' : 'scrollLeft';
        const max = a === 'y' ? el.scrollHeight - el.clientHeight : el.scrollWidth - el.clientWidth;
        el[prop] = 0;
        const deltas: number[] = [];
        let last = performance.now();
        const step = Math.max(max / 150, 40);
        while (el[prop] < max) {
          el[prop] = Math.min(max, el[prop] + step);
          await new Promise((res) => requestAnimationFrame(() => res(null)));
          const now = performance.now();
          deltas.push(now - last);
          last = now;
        }
        deltas.sort((x, y) => x - y);
        return { n: deltas.length, worst: deltas[deltas.length - 1] ?? 0 };
      }, axis);
      frames.push(`${roles.join('+')} ${axis}: ${r.n} frames, worst ${r.worst.toFixed(1)} ms`);
    }
    await waitGridComplete(page);
    for (const r of roles) await roleBtn(r).click(); // clear the selection again
    await waitGridComplete(page);
  }
  const uiMs = Date.now() - t0;
  const heap = await heapUsed(client);
  const long = await page.evaluate(() => (window as unknown as { __long: number[] }).__long);
  const worstLong = long.reduce((m, d) => Math.max(m, d), 0);
  const mb = (b: number) => (b / 1024 / 1024).toFixed(1);

  console.log(
    [
      'grid request latency in the browser (median / worst of 15, response bytes):',
      ...Object.entries(lat).map(([k, v]) => `  ${k}: ${v.p50.toFixed(1)} / ${v.worst.toFixed(1)} ms, ${(v.bytes / 1024).toFixed(1)} KB`),
      `UI run (4 selections x 4 zoom levels, 2 pan sweeps each): ${uiMs} ms`,
      ...frames.map((f) => `  ${f}`),
      `JS heap after the run: ${mb(heap)} MB`,
      `long tasks (>50 ms): ${long.length}, worst ${worstLong.toFixed(0)} ms`,
    ].join('\n'),
  );

  expect(heap).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(worstLong).toBeLessThan(50);
  // The role filter costs one pass over the shard table: no more than a few times the plain request.
  for (const [filtered, plain] of [
    ['slice, role=warm', 'slice, no filter'],
    ['aggregate K=250, role=warm', 'aggregate K=250, no filter'],
    ['aggregate K=250, role=hot,warm,cold', 'aggregate K=250, no filter'],
  ] as const) {
    expect(lat[filtered]!.p50, `${filtered} vs ${plain}`).toBeLessThan(Math.max(lat[plain]!.p50 * 4, 60));
  }
});
