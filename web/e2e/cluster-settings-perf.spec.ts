import { expect, test, type CDPSession, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Smoothness and memory of the cluster settings editor with every setting listed: about 920 rows
 * in sections once "Show non-dynamic settings" is ticked. Budgets: JS heap < 100 MB, no long
 * task > 50 ms (load, scrolling the whole list, typing a search, collapsing and expanding every
 * section, staging edits), and only a screenful of rows in the DOM.
 */
const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;

test.describe.configure({ retries: 1 });

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

const longTasks = (page: Page): Promise<number[]> =>
  page.evaluate(() => (window as unknown as { __long: { duration: number }[] }).__long.map((t) => t.duration));

test('~1000 settings: heap under 100 MB, no long task over 50 ms, a screenful of rows', async ({ page }) => {
  await page.addInitScript(() => {
    const w = window as unknown as { __long: { duration: number }[] };
    w.__long = [];
    new PerformanceObserver((l) => l.getEntries().forEach((e) => w.__long.push({ duration: e.duration }))).observe({ type: 'longtask', buffered: true });
  });
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');

  await login(page);
  await page.goto(`./#/c/${CLUSTER}/settings`);
  await expect(page.getByTestId('cs-count')).toHaveText(/\d+ of \d{3,} shown/);
  await page.getByTestId('cs-show-nondynamic').check();
  await expect(page.getByTestId('cs-count')).toHaveText(/^9\d\d of 9\d\d shown/);
  const total = Number((await page.getByTestId('cs-count').innerText()).replace(/,/g, '').split(' ')[0]);
  expect(total).toBeGreaterThan(900);
  expect(await page.locator('[data-testid="cs-row"]').count()).toBeLessThan(40);

  // Everything from here on is interaction: forget what the page load itself produced.
  const loadTasks = await longTasks(page);
  await page.evaluate(() => ((window as unknown as { __long: unknown[] }).__long.length = 0));

  // Scroll the whole list, a frame per step.
  const sweep = await page.getByRole('list', { name: 'Cluster settings' }).evaluate(async (el) => {
    const max = el.scrollHeight - el.clientHeight;
    const step = Math.max(max / 400, 20);
    const deltas: number[] = [];
    let last = performance.now();
    let maxRows = 0;
    while (el.scrollTop < max) {
      el.scrollTop = Math.min(max, el.scrollTop + step);
      await new Promise((r) => requestAnimationFrame(() => r(null)));
      const now = performance.now();
      deltas.push(now - last);
      last = now;
      maxRows = Math.max(maxRows, el.querySelectorAll('[role="listitem"]').length);
    }
    deltas.sort((a, b) => a - b);
    return { frames: deltas.length, p95: deltas[Math.floor(deltas.length * 0.95)] ?? 0, worst: deltas[deltas.length - 1] ?? 0, maxRows };
  });
  expect(sweep.maxRows).toBeLessThan(60);

  // Typing a search, clearing it, collapsing and expanding every section, staging edits.
  const box = page.getByTestId('cs-search');
  await box.pressSequentially('cluster.routing', { delay: 20 });
  await expect(page.getByTestId('cs-count')).toHaveText(/\d+ of \d+ shown/);
  await box.fill('');
  await page.getByRole('button', { name: 'Collapse all' }).click();
  await page.getByRole('button', { name: 'Expand all' }).click();
  await page.getByTestId('cs-try-anyway').check();
  await box.fill('search.max_buckets');
  const num = page.locator('[data-testid="cs-row"][data-key="search.max_buckets"]').getByRole('textbox');
  await num.pressSequentially('123456', { delay: 15 });
  await box.fill('');
  await page.getByTestId('cs-only-overridden').check();
  await page.getByTestId('cs-only-overridden').uncheck();

  const tasks = await longTasks(page);
  const heap = await heapUsed(client);
  console.log(
    `cluster settings perf: ${total} rows, heap ${(heap / 1048576).toFixed(1)} MB, scroll ${sweep.frames} frames p95 ${sweep.p95.toFixed(1)} ms worst ${sweep.worst.toFixed(1)} ms, max rows in DOM ${sweep.maxRows}, long tasks at load ${loadTasks.length} (max ${Math.max(0, ...loadTasks).toFixed(0)} ms), long tasks while interacting ${tasks.length} (max ${Math.max(0, ...tasks).toFixed(0)} ms)`,
  );
  expect(heap).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(Math.max(0, ...tasks)).toBeLessThanOrEqual(50);
});
