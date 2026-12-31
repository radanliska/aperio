import { expect, test, type CDPSession } from '@playwright/test';
import { CLUSTER, MIN_INDICES, counts, login, scroller, waitForRows, goToTab } from './helpers';

const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;

// A single main-thread stall above 50 ms from the machine itself (a background process, a
// compositor hiccup) shows up about once in ten runs. One retry absorbs that; a real regression
// fails every attempt. scripts/e2e.sh reports a retried pass as PASS* so it stays visible.
test.describe.configure({ retries: 1 });

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

test('50k indices: scrolling the whole list, refresh ticks and filtering stay within 100 MB of JS heap', async ({
  page,
}) => {
  test.setTimeout(240_000);
  await page.addInitScript(() => {
    const w = window as unknown as { __long: { start: number; duration: number }[] };
    w.__long = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.__long.push({ start: e.startTime, duration: e.duration });
    }).observe({ type: 'longtask', buffered: true });
  });

  // This test measures the polling path (timer ticks). With the event stream live the timer only
  // runs as a 60 s safety net, so the stream is blocked here; e2e/events.spec.ts covers the live path.
  await page.route('**/api/c/*/events**', (route) => route.abort());
  await login(page);
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');

  const t0 = Date.now();
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);
  const firstRows = Date.now() - t0;
  const baseline = await heapUsed(client);

  // Fast refresh so several ticks happen while scrolling.
  await page.getByLabel('Refresh interval').selectOption({ label: 'Every 5 s' });
  // 50,000 synthetic indices plus the dated groups and data stream backing indices of the mock
  const total = (await counts(page)).total;
  expect(total).toBeGreaterThanOrEqual(MIN_INDICES);
  expect(total).toBeLessThan(MIN_INDICES * 1.01);

  // Scroll through the whole list, one animation frame at a time, 900 px per frame (~32 rows).
  const scrollStats = await scroller(page).evaluate(async (el) => {
    const deltas: number[] = [];
    let last = performance.now();
    const max = el.scrollHeight - el.clientHeight;
    while (el.scrollTop < max) {
      el.scrollTop = Math.min(max, el.scrollTop + 900);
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
  });
  const frames = scrollStats.frames;
  await waitForRows(page);
  const domDuringScroll = await page.evaluate(() => document.querySelectorAll('*').length);
  const afterScroll = await heapUsed(client);

  // Scroll back with a different pattern (jumps), then sit through refresh ticks.
  for (const r of [0.75, 0.1, 0.5, 0.9, 0]) {
    await scroller(page).evaluate((el, ratio) => {
      el.scrollTop = (el.scrollHeight - el.clientHeight) * ratio;
    }, r);
    await page.waitForTimeout(300);
  }
  const requests: string[] = [];
  page.on('request', (req) => {
    if (req.url().includes('/api/c/')) requests.push(new URL(req.url()).pathname.split('/').pop() ?? '');
  });
  await page.waitForTimeout(16_000); // three or more 5 s ticks
  const summaries = requests.filter((r) => r === 'summary').length;
  const windows = requests.filter((r) => r === 'indices').length;

  // Filtering and sorting while measuring.
  await page.getByPlaceholder(/Filter by name/).pressSequentially('logs-', { delay: 40 });
  await page.waitForTimeout(800);
  await page.getByRole('columnheader', { name: /Store size/ }).getByRole('button').click();
  await waitForRows(page);
  await page.getByRole('link', { name: 'Nodes', exact: true }).click();
  await waitForRows(page);
  await goToTab(page, 'Indices');
  await waitForRows(page);

  const finalHeap = await heapUsed(client);
  const domNodes = await page.evaluate(() => document.querySelectorAll('*').length);
  const longTasks = await page.evaluate(
    () => (window as unknown as { __long: { start: number; duration: number }[] }).__long,
  );
  const worst = longTasks.reduce((m, t) => Math.max(m, t.duration), 0);
  const mb = (b: number) => (b / 1024 / 1024).toFixed(1);

  console.log(
    [
      `time to first rows (goto -> row visible): ${firstRows} ms`,
      `JS heap: baseline ${mb(baseline)} MB, after full scroll (${frames} frames) ${mb(afterScroll)} MB, final ${mb(finalHeap)} MB`,
      `frame time while scrolling 900 px/frame: p95 ${scrollStats.p95.toFixed(1)} ms, worst ${scrollStats.worst.toFixed(1)} ms`,
      `DOM nodes: ${domDuringScroll} after the full scroll (50k rows, unfiltered), ${domNodes} at the end`,
      `refresh ticks seen in ~16 s: summary x${summaries}, indices windows x${windows}`,
      `long tasks (>50 ms): ${longTasks.length}, worst ${worst.toFixed(0)} ms`,
    ].join('\n'),
  );

  expect(finalHeap).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(afterScroll).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(domDuringScroll).toBeLessThan(3000);
  expect(summaries).toBeGreaterThanOrEqual(2);
  // SCOPE 6: scroll and filter over 50k indices without main-thread stalls longer than 50 ms.
  expect(longTasks.length, `long tasks (>50 ms), worst ${worst.toFixed(0)} ms`).toBe(0);
});
