import { expect, test, type CDPSession, type Page } from '@playwright/test';
import { CLUSTER, login, scroller } from './helpers';

/**
 * Smoothness and memory of the Relocating tab at 50k indices / 200 nodes with 3,000 shards moving and
 * 4,000 planned moves (the mock started with `--relocating 3000 --planned 4000`; scripts/e2e.sh group
 * `relocating-perf`). Budgets: JS heap < 100 MB, no long task > 50 ms, every page the server sends
 * < 50 KB (uncompressed JSON). APERIO_E2E_CPU_THROTTLE=4 repeats it with a 4x slower CPU.
 */
const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;
const PAGE_LIMIT_BYTES = 50 * 1024;
const MOVING = 3000;
const PLANNED = 4000;
const throttle = Number(process.env['APERIO_E2E_CPU_THROTTLE'] ?? '1');

test.describe.configure({ retries: 1 });

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

const longTasks = (page: Page) =>
  page.evaluate(() => (window as unknown as { __long: { duration: number }[] }).__long.map((t) => t.duration));

/** The sort button of a column header (the header text, arrows aside). */
const sortBy = (page: Page, header: RegExp) => page.getByRole('columnheader', { name: header }).getByRole('button');

const rows = (page: Page) => page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)');

/** Scrolls the table from top to bottom, one animation frame per step; reports the frame times. */
async function sweep(page: Page, frames: number): Promise<{ frames: number; p50: number; p95: number; worst: number }> {
  return scroller(page).evaluate(async (el, n) => {
    const max = el.scrollHeight - el.clientHeight;
    el.scrollTop = 0;
    await new Promise((r) => requestAnimationFrame(() => r(null)));
    const step = Math.max(max / n, 20);
    const deltas: number[] = [];
    let last = performance.now();
    // The list can shrink while sweeping (a refresh lands), so the end is re-read every frame.
    while (el.scrollTop < el.scrollHeight - el.clientHeight - 1) {
      el.scrollTop = Math.min(el.scrollHeight - el.clientHeight, el.scrollTop + step);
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

test('relocating at 3,000 moves and 4,000 planned moves: heap, long tasks, scrolling, page sizes', async ({ page }) => {
  test.setTimeout(240_000);
  await page.addInitScript(() => {
    const w = window as unknown as { __long: { start: number; duration: number }[] };
    w.__long = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.__long.push({ start: e.startTime, duration: e.duration });
    }).observe({ type: 'longtask', buffered: true });
  });
  const bodies: { url: string; bytes: number }[] = [];
  page.on('response', (r) => {
    if (/\/relocations(\/planned)?\?/.test(r.url()) && r.status() === 200) {
      void r.body().then((b) => bodies.push({ url: r.url(), bytes: b.length })).catch(() => undefined);
    }
  });
  await login(page);
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');
  if (throttle > 1) await client.send('Emulation.setCPUThrottlingRate', { rate: throttle });
  await page.evaluate(() => ((window as unknown as { __long: unknown[] }).__long.length = 0));

  // ---- Active: first rows, scrolling through all rows, sorting, filtering, refreshing ----------
  const t0 = Date.now();
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('reloc-moving')).toHaveText('3,000');
  await expect(rows(page).first()).toBeVisible();
  const firstMs = Date.now() - t0;
  expect(Number((await page.getByTestId('reloc-moving').innerText()).replace(/,/g, ''))).toBeGreaterThanOrEqual(MOVING);
  const baseline = await heapUsed(client);

  const sweeps = [];
  for (let i = 0; i < 3; i++) sweeps.push(await sweep(page, 300));
  for (const [header, filter] of [
    [/Bytes copied/, ''],
    [/Bytes copied/, ''],
    [/Index/, 'logs'],
    [/Elapsed/, ''],
    [/From/, ''],
  ] as const) {
    await sortBy(page, header).click();
    await page.getByTestId('reloc-filter').fill(filter);
    await expect(rows(page).first()).toBeVisible();
  }
  await page.getByTestId('reloc-filter').fill('');
  for (let i = 0; i < 6; i++) {
    await page.getByRole('button', { name: 'Refresh', exact: true }).click();
    await page.waitForTimeout(150);
  }
  const afterActive = await heapUsed(client);
  const activeLong = await longTasks(page);
  await page.evaluate(() => ((window as unknown as { __long: unknown[] }).__long.length = 0));

  // ---- Planned: first rows, scrolling through all rows, sorting, filtering -------------------------
  const t1 = Date.now();
  await page.getByTestId('sub-planned').click();
  await expect(page.getByTestId('planned-count')).toContainText(`${PLANNED.toLocaleString('en-US')} planned moves`);
  await expect(rows(page).first()).toBeVisible();
  const plannedMs = Date.now() - t1;
  const psweeps = [];
  for (let i = 0; i < 3; i++) psweeps.push(await sweep(page, 300));
  for (const [header, filter] of [
    [/To/, ''],
    [/From/, 'warm'],
    [/Shard/, ''],
  ] as const) {
    await sortBy(page, header).click();
    await page.getByTestId('planned-filter').fill(filter);
    await expect(rows(page).first()).toBeVisible();
  }
  const afterPlanned = await heapUsed(client);
  const plannedLong = await longTasks(page);
  await page.waitForTimeout(500); // late response bodies

  const mb = (n: number) => `${(n / 1048576).toFixed(1)} MB`;
  const worst = (s: { p95: number; worst: number }[]) => ({
    p95: Math.max(...s.map((x) => x.p95)),
    worst: Math.max(...s.map((x) => x.worst)),
  });
  const maxBody = Math.max(0, ...bodies.map((b) => b.bytes));
  console.log(
    `relocating active: first rows ${firstMs} ms, JS heap ${mb(baseline)} -> ${mb(afterActive)}, frame p95 ${worst(sweeps).p95.toFixed(1)} ms (worst ${worst(sweeps).worst.toFixed(0)} ms), long tasks ${activeLong.length}${activeLong.length ? ` (${activeLong.map((d) => d.toFixed(0)).join(', ')} ms)` : ''}`,
  );
  console.log(
    `relocating planned: first rows ${plannedMs} ms, JS heap ${mb(afterPlanned)}, frame p95 ${worst(psweeps).p95.toFixed(1)} ms (worst ${worst(psweeps).worst.toFixed(0)} ms), long tasks ${plannedLong.length}${plannedLong.length ? ` (${plannedLong.map((d) => d.toFixed(0)).join(', ')} ms)` : ''}`,
  );
  console.log(`relocating pages: ${bodies.length} responses, largest ${(maxBody / 1024).toFixed(1)} KB uncompressed`);

  expect(bodies.length).toBeGreaterThan(20);
  expect(maxBody).toBeLessThan(PAGE_LIMIT_BYTES);
  expect(afterActive).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(afterPlanned).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(activeLong.filter((d) => d > 50)).toEqual([]);
  expect(plannedLong.filter((d) => d > 50)).toEqual([]);
});
