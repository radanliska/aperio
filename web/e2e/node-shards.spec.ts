import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, loadedRows, login, scroller, waitForRows } from './helpers';

/**
 * "Indices and shards" of the node detail on the pristine synthetic mock (50,000 indices, 200
 * nodes; scripts/e2e.sh group `node-shards`): the tab strip and its route, the shard table and the
 * grouped view (sort, filter, links), and the numbers of the windowed endpoint for the busiest
 * node (latency of a window and of a revalidation, response size, JS heap). Read only.
 */
const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;

interface NodeRowLite {
  name: string;
  shards: number;
}

async function busiestNode(page: Page): Promise<NodeRowLite> {
  const r = await page.request.get(`./api/c/${CLUSTER}/nodes?sort=shards&dir=desc&limit=1`);
  expect(r.status()).toBe(200);
  return ((await r.json()) as { rows: NodeRowLite[] }).rows[0]!;
}

const count = (page: Page) => page.getByTestId('ns-count');
const sizeCells = (page: Page) => loadedRows(page).locator('.cell:nth-child(6)');

test('the node detail has an Overview and an Indices and shards section, addressed by the route', async ({ page }) => {
  await login(page);
  const node = await busiestNode(page);
  expect(node.shards).toBeGreaterThan(1000);
  await page.goto(`./#/c/${CLUSTER}/node/${encodeURIComponent(node.name)}`);
  await expect(page.getByTestId('node-gauges')).toBeVisible();
  await expect(page.getByTestId('node-section-overview')).toHaveAttribute('aria-selected', 'true');

  await page.getByTestId('node-section-shards').click();
  await expect(page).toHaveURL(new RegExp(`/node/${encodeURIComponent(node.name)}/shards$`));
  await expect(page.getByTestId('node-section-shards')).toHaveAttribute('aria-selected', 'true');
  await waitForRows(page);
  await expect(count(page)).toContainText(`${node.shards.toLocaleString('en-US')} shards`);
  await page.screenshot({ path: 'e2e/screenshots/node-shards.png' });

  // A link to the section opens it directly, also after a reload.
  await page.reload();
  await waitForRows(page);
  await expect(page.getByTestId('node-section-shards')).toHaveAttribute('aria-selected', 'true');

  // Back to the overview.
  await page.getByTestId('node-section-overview').click();
  await expect(page.getByTestId('node-gauges')).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/node/${encodeURIComponent(node.name)}$`));
});

test('the shard table sorts and filters on the server and links to the index', async ({ page }) => {
  await login(page);
  const node = await busiestNode(page);
  await page.goto(`./#/c/${CLUSTER}/node/${encodeURIComponent(node.name)}/shards`);
  await waitForRows(page);

  // Default order: by index name.
  const names = await loadedRows(page).getByTestId('ns-index').allInnerTexts();
  expect(names.length).toBeGreaterThan(5);
  expect([...names].sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()))).toEqual(names);

  // Sort by size, largest first.
  const header = page.getByRole('columnheader', { name: /^Size/ });
  await header.getByRole('button').click();
  await expect(header).toHaveAttribute('aria-sort', 'descending');
  await expect.poll(async () => (await sizeCells(page).first().innerText()).trim()).not.toBe('');
  const parse = (t: string) => {
    const m = /([\d.]+)\s*(B|KB|MB|GB|TB)/i.exec(t);
    if (!m) return 0;
    return Number(m[1]) * 1024 ** ['B', 'KB', 'MB', 'GB', 'TB'].indexOf(m[2]!.toUpperCase());
  };
  const sizes = (await sizeCells(page).allInnerTexts()).map(parse);
  expect(sizes.length).toBeGreaterThan(5);
  for (let i = 1; i < sizes.length; i++) expect(sizes[i - 1]!).toBeGreaterThanOrEqual(sizes[i]! * 0.99);

  // Filter by a piece of an index name; replicas only.
  const piece = names[0]!.slice(0, 6);
  await page.getByTestId('ns-search').fill(piece);
  await expect.poll(async () => (await count(page).innerText()).includes(' of ')).toBe(true);
  await page.getByTestId('ns-copy').selectOption('replica');
  await expect.poll(async () => (await loadedRows(page).count()) > 0).toBe(true);
  const types = await loadedRows(page).locator('.cell:nth-child(3)').allInnerTexts();
  expect(types.every((t) => t.trim() === 'replica')).toBe(true);
  const rows = await loadedRows(page).getByTestId('ns-index').allInnerTexts();
  expect(rows.every((n) => n.toLowerCase().includes(piece.toLowerCase()))).toBe(true);

  // A shard number opens the shards of that index; the index name opens its detail.
  const first = rows[0]!;
  await loadedRows(page).first().getByTestId('ns-shard-link').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/.+/shards$`));
  await expect(page.getByRole('tab', { name: 'Shards' })).toHaveAttribute('aria-selected', 'true');
  await page.goBack();
  await waitForRows(page);
  await page.getByTestId('ns-search').fill(first);
  await expect.poll(async () => (await loadedRows(page).getByTestId('ns-index').allInnerTexts()).includes(first)).toBe(true);
  await loadedRows(page).getByTestId('ns-index').first().click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/[^/]+$`));
});

test('the grouped view lists the indices on the node', async ({ page }) => {
  await login(page);
  const node = await busiestNode(page);
  await page.goto(`./#/c/${CLUSTER}/node/${encodeURIComponent(node.name)}/shards`);
  await waitForRows(page);
  await page.getByTestId('ns-view-indices').click();
  await expect(page.getByRole('columnheader', { name: /^Primaries/ })).toBeVisible();
  await expect(page.getByTestId('ns-state')).toHaveCount(0);
  await expect(count(page)).toContainText(/indices, [\d,]+ shards/);
  await waitForRows(page);
  const header = page.getByRole('columnheader', { name: /^Shards/ });
  await header.getByRole('button').click();
  await expect(header).toHaveAttribute('aria-sort', 'descending');
  await waitForRows(page);
  await expect.poll(async () => await loadedRows(page).count()).toBeGreaterThan(3);
  const shards = (await loadedRows(page).locator('.cell:nth-child(2)').allInnerTexts()).map((t) => Number(t.replace(/,/g, '')));
  for (let i = 1; i < shards.length; i++) expect(shards[i - 1]!).toBeGreaterThanOrEqual(shards[i]!);
});

test('windows of the busiest node: latency, response size, and browser heap', async ({ page }) => {
  test.setTimeout(120_000);
  await login(page);
  const node = await busiestNode(page);
  const path = `./api/c/${CLUSTER}/nodes/${encodeURIComponent(node.name)}/shards`;
  const measure = (url: string, n: number) =>
    page.evaluate(
      async ({ url, n }) => {
        const times: number[] = [];
        let bytes = 0;
        for (let i = 0; i < n; i++) {
          const t0 = performance.now();
          const r = await fetch(url, { cache: 'no-store', credentials: 'same-origin' });
          bytes = (await r.arrayBuffer()).byteLength;
          times.push(performance.now() - t0);
        }
        times.sort((a, b) => a - b);
        return { p50: times[Math.floor(times.length / 2)]!, worst: times[times.length - 1]!, bytes };
      },
      { url, n },
    );
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  const cases: Array<[string, string]> = [
    ['window 200, by index', `${path}?limit=200`],
    ['window 200, by size desc', `${path}?limit=200&sort=size&dir=desc`],
    ['window 200, filtered', `${path}?limit=200&q=logs`],
    ['grouped 200', `${path}?limit=200&view=indices`],
  ];
  for (const [label, url] of cases) {
    await measure(url, 2);
    const m = await measure(url, 15);
    console.log(`node shards ${label}: p50 ${m.p50.toFixed(1)} ms, worst ${m.worst.toFixed(1)} ms, ${(m.bytes / 1024).toFixed(1)} KB (node holds ${node.shards} shards)`);
    expect(m.p50).toBeLessThan(500);
  }
  // A revalidation of an unchanged window is a 304 without a body.
  const first = await page.request.get(`${path}?limit=200`);
  const etag = first.headers()['etag']!;
  const again = await page.request.get(`${path}?limit=200`, { headers: { 'if-none-match': etag } });
  expect(again.status()).toBe(304);

  // Scroll through the whole shard table, then read the heap.
  await page.goto(`./#/c/${CLUSTER}/node/${encodeURIComponent(node.name)}/shards`);
  await waitForRows(page);
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');
  await scroller(page).evaluate(async (el) => {
    const max = el.scrollHeight - el.clientHeight;
    for (let y = 0; y <= max; y += 4000) {
      el.scrollTop = y;
      await new Promise((r) => requestAnimationFrame(() => r(null)));
    }
    el.scrollTop = max;
  });
  await expect.poll(async () => (await loadedRows(page).count()) > 0).toBe(true);
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  const heap = metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
  console.log(`node shards JS heap after scrolling ${node.shards} shards: ${(heap / 1024 / 1024).toFixed(1)} MB`);
  expect(heap).toBeGreaterThan(0);
  expect(heap).toBeLessThan(HEAP_LIMIT_BYTES);
});
