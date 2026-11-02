import { expect, test, type CDPSession, type Page } from '@playwright/test';
import { CLUSTER, login, scroller } from './helpers';

/**
 * Backlog item 14: the Planned sub-tab estimates how much data the planned moves transfer. Runs against
 * the synthetic 50,000-index / 200-node cluster started with `--relocating 0 --planned 5500`
 * (scripts/e2e.sh group `relocating-planned-size`): more moves than the 5,000 the list keeps, so the
 * list is a sample while the byte total and the per-target-node summary cover all 5,500.
 * Budgets: JS heap < 100 MB, no long task > 50 ms, every page the server sends < 50 KB.
 */
const SHOT = 'e2e/screenshots';
const PLANNED = 5500;
const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;
const PAGE_LIMIT_BYTES = 50 * 1024;

const rows = (page: Page) => page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)');
const stat = (page: Page, text: string) => page.getByTestId('planned-stat').filter({ hasText: text });
const num = (s: string) => Number(s.replace(/,/g, ''));
const UNIT: Record<string, number> = { B: 1, KB: 1024, MB: 1024 ** 2, GB: 1024 ** 3, TB: 1024 ** 4, PB: 1024 ** 5 };
/** "62.4 TB" to bytes (rounded to the displayed precision). */
const bytesOf = (text: string): number => {
  const m = /(\d+(?:\.\d+)?)\s*(B|KB|MB|GB|TB|PB)/.exec(text);
  if (!m) throw new Error(`no size in "${text}"`);
  return Number(m[1]) * (UNIT[m[2]!] ?? 1);
};

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

async function openPlanned(page: Page): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/relocating/planned`);
  await expect(page.getByTestId('planned-stats')).toContainText('to move');
  await expect(rows(page).first()).toBeVisible();
}

test('the stats line says "about X to move" with a hint that it is an estimate; the list is a sample, the total is not', async ({ page }) => {
  await login(page);
  await openPlanned(page);
  await expect(page.getByTestId('planned-truncated')).toContainText(`${PLANNED.toLocaleString('en-US')} moves`);
  await expect(page.getByTestId('planned-truncated')).toContainText('cover all of them');
  const item = stat(page, 'to move');
  await expect(item).toContainText(/about \d+(\.\d+)? (GB|TB|PB) to move/);

  // The figure is the server's total over ALL moves: compare it with the API.
  const api = await page.evaluate(async (cluster) => {
    const r = await fetch(`api/c/${cluster}/relocations/planned?limit=1`, { credentials: 'same-origin' });
    return (await r.json()) as { moves_bytes_total: number; moves_unknown_size: number; total_moves: number; total: number; target_nodes: { moves: number; bytes: number }[] };
  }, CLUSTER);
  expect(api.total_moves).toBe(PLANNED);
  expect(api.total).toBe(5000); // the rows are capped ...
  expect(api.moves_bytes_total).toBeGreaterThan(0);
  expect(api.moves_unknown_size).toBe(0);
  expect(api.target_nodes.reduce((a, t) => a + t.moves, 0)).toBeLessThanOrEqual(PLANNED); // ... the summary is not (top 100 targets)
  const shown = bytesOf(await item.locator('b').innerText());
  expect(Math.abs(shown - api.moves_bytes_total) / api.moves_bytes_total).toBeLessThan(0.01);

  // The hint says ESTIMATE, where the sizes come from, the reuse caveat, and that a capped list is a sample.
  await item.getByTestId('hint').hover();
  const text = page.getByTestId('hint-text');
  await expect(text).toContainText('ESTIMATE');
  await expect(text).toContainText('last cluster snapshot');
  await expect(text).toContainText('replica may find part of its data already on the target');
  await expect(text).toContainText('sample of the first 5,000');
  await expect(text).toContainText('covers all 5,500 planned moves');
  await page.screenshot({ path: `${SHOT}/relocating-planned-size-hint.png`, clip: { x: 0, y: 120, width: 1440, height: 380 } });
  await page.mouse.move(0, 0);

  // The existing stats have hints too.
  for (const [label, words] of [
    ['undesired allocations', 'not on the node the desired balance chose'],
    ['balance computation', 'desired balance'],
  ] as const) {
    await stat(page, label).getByTestId('hint').focus();
    await expect(page.getByTestId('hint-text')).toContainText(words);
    await page.keyboard.press('Escape');
  }
});

test('every row has an estimated size; the size column sorts, the biggest first', async ({ page }) => {
  await login(page);
  await openPlanned(page);
  const sizeCells = () => rows(page).evaluateAll((els) => els.slice(0, 12).map((e) => e.querySelector('.size')?.textContent?.trim() ?? ''));
  for (const s of await sizeCells()) expect(s).toMatch(/^\d+(\.\d+)? (B|KB|MB|GB|TB)$/);
  await page.getByRole('columnheader', { name: /Size/ }).getByRole('button').click();
  await expect(page.getByRole('columnheader', { name: /Size/ })).toHaveAttribute('aria-sort', 'descending');
  await expect.poll(async () => {
    const v = (await sizeCells()).map(bytesOf);
    return v.length > 3 && v.every((x, i) => i === 0 || v[i - 1]! >= x * 0.99);
  }).toBe(true);
  await page.getByRole('columnheader', { name: /Size/ }).getByRole('button').click();
  await expect(page.getByRole('columnheader', { name: /Size/ })).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(async () => {
    const v = (await sizeCells()).map(bytesOf);
    return v.length > 3 && v.every((x, i) => i === 0 || v[i - 1]! <= x * 1.01);
  }).toBe(true);

  // The panel of a row repeats the size and calls it an estimate.
  await rows(page).first().locator('button.idx').click();
  await expect(page.getByTestId('panel-planned-size')).toContainText(/Estimated size: \d/);
});

test('the per-target-node summary: biggest first, one scale, collapsible, covers all moves', async ({ page }) => {
  await login(page);
  await openPlanned(page);
  const summary = page.getByTestId('planned-targets');
  await expect(summary).toBeVisible();
  const items = page.getByTestId('planned-target');
  expect(await items.count()).toBe(8); // collapsed to the first eight
  const title = await summary.locator('.toggle').innerText();
  const m = /\((\d+) nodes?\)/.exec(title);
  expect(m).not.toBeNull();
  const nodes = Number(m![1]);
  expect(nodes).toBeGreaterThan(8);
  expect(nodes).toBeLessThanOrEqual(100 + 100); // listed (<= 100) plus the rest

  const sizes = (await page.getByTestId('planned-target-size').allInnerTexts()).map(bytesOf);
  expect(sizes.every((x, i) => i === 0 || sizes[i - 1]! >= x * 0.99)).toBe(true);
  // The moves per node add up to the planned moves (all of them, not the capped list).
  await page.getByTestId('planned-targets-more').click();
  const count = await items.count();
  expect(count).toBeGreaterThan(8);
  const moves = (await items.locator('.moves').allInnerTexts()).map((t) => num(t.split(' ')[0]!));
  const sum = moves.reduce((a, b) => a + b, 0);
  const more = /and (\d+) more nodes?/.exec((await summary.innerText()));
  if (!more) expect(sum).toBe(PLANNED);
  else expect(sum).toBeLessThanOrEqual(PLANNED);
  await expect(page.getByTestId('planned-targets-more')).toHaveText('Show fewer nodes');
  await page.screenshot({ path: `${SHOT}/relocating-planned-size-targets.png` });
  await page.getByTestId('planned-targets-more').click();
  expect(await items.count()).toBe(8);
  // The whole section folds away.
  await page.getByTestId('planned-targets-toggle').click();
  await expect(items).toHaveCount(0);
  await page.getByTestId('planned-targets-toggle').click();
  expect(await items.count()).toBe(8);
});

test('perf at 50k indices / 200 nodes: heap, long tasks, page size, and the cold read of the sizes', async ({ page }) => {
  test.setTimeout(180_000);
  await page.addInitScript(() => {
    const w = window as unknown as { __long: { duration: number }[] };
    w.__long = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.__long.push({ duration: e.duration });
    }).observe({ type: 'longtask', buffered: true });
  });
  const bodies: number[] = [];
  page.on('response', (r) => {
    if (/\/relocations\/planned\?/.test(r.url()) && r.status() === 200) {
      void r.body().then((b) => bodies.push(b.length)).catch(() => undefined);
    }
  });
  await login(page);
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');
  await page.evaluate(() => ((window as unknown as { __long: unknown[] }).__long.length = 0));

  const t0 = Date.now();
  await openPlanned(page);
  await expect(page.getByTestId('planned-targets')).toBeVisible();
  const firstMs = Date.now() - t0;
  // Server cost, warm and cold, as the browser sees it (the desired balance is cached for 5 s).
  const timings = await page.evaluate(async (cluster) => {
    const one = async () => {
      const t = performance.now();
      const r = await fetch(`api/c/${cluster}/relocations/planned?limit=100`, { credentials: 'same-origin' });
      const b = await r.arrayBuffer();
      return { ms: performance.now() - t, bytes: b.byteLength };
    };
    const warm = await one();
    await new Promise((r) => setTimeout(r, 5500));
    const cold = await one();
    return { warm, cold };
  }, CLUSTER);
  for (let i = 0; i < 3; i++) {
    for (const h of [/Size/, /To/, /Shard/]) {
      await page.getByRole('columnheader', { name: h }).getByRole('button').click();
      await expect(rows(page).first()).toBeVisible();
    }
  }
  await scroller(page).evaluate(async (el) => {
    const max = el.scrollHeight - el.clientHeight;
    for (let y = 0; y <= max; y += Math.max(max / 120, 20)) {
      el.scrollTop = y;
      await new Promise((r) => requestAnimationFrame(() => r(null)));
    }
  });
  await page.getByTestId('planned-targets-more').click();
  await page.waitForTimeout(500);
  const heap = await heapUsed(client);
  const long = await page.evaluate(() => (window as unknown as { __long: { duration: number }[] }).__long.map((t) => t.duration));
  const maxBody = Math.max(0, ...bodies, timings.warm.bytes, timings.cold.bytes);
  const mb = (n: number) => `${(n / 1048576).toFixed(1)} MB`;
  console.log(
    `planned sizes: first view ${firstMs} ms, planned page warm ${timings.warm.ms.toFixed(0)} ms / cold ${timings.cold.ms.toFixed(0)} ms (${(timings.cold.bytes / 1024).toFixed(1)} KB), largest page ${(maxBody / 1024).toFixed(1)} KB, JS heap ${mb(heap)}, long tasks ${long.length}${long.length ? ` (${long.map((d) => d.toFixed(0)).join(', ')} ms)` : ''}`,
  );
  expect(maxBody).toBeLessThan(PAGE_LIMIT_BYTES);
  expect(heap).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(long.filter((d) => d > 50)).toEqual([]);
});

test('screenshots in light and dark', async ({ page }) => {
  await login(page);
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await openPlanned(page);
    await expect(page.getByTestId('planned-targets')).toBeVisible();
    await page.screenshot({ path: `${SHOT}/relocating-planned-size-${scheme}.png` });
  }
});
