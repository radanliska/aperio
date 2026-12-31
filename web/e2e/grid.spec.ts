import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, MIN_INDICES, SCALE_NODES, counts, login, waitForRows } from './helpers';
import { cellAreaPoint, gridState, openGrid, scrollerOf, waitGridComplete, zoomAt } from './gridhelpers';

test.describe.configure({ mode: 'serial' });

const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });

/** The names of the first rows of the Indices tab (it must be the open tab). */
async function firstRowNames(page: Page, n: number): Promise<string[]> {
  const names = await page.locator('.body [role="row"] .mono').allInnerTexts();
  return names.slice(0, n);
}

test('the Overview tab is the default (on the Shards view); the density map renders aggregates, zooms into cells, light and dark', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}`);
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/grid$`));
  // The Cerebro-style paged matrix is the default view; the density map is one click away.
  await expect(page.getByTestId('view-shards')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('shard-matrix')).toBeVisible();
  await expect(page.getByTestId('grid-view')).toHaveCount(0);
  await page.getByTestId('view-density').click();
  await expect(page.getByTestId('view-density')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('shard-matrix')).toHaveCount(0);
  const t0 = Date.now();
  const s0 = await waitGridComplete(page);
  console.log(`grid first complete paint: ${Date.now() - t0} ms after navigation`);
  expect(s0.mode).toBe('aggregate');
  expect(s0.matched).toBeGreaterThan(MIN_INDICES - 1_000); // 50,000 on a fresh mock; the ops tests delete a few
  expect(s0.cols).toBe(SCALE_NODES + 1);
  expect(s0.heldTiles).toBeLessThanOrEqual(50_000);
  await expect(page.getByTestId('grid-summary')).toContainText(new RegExp(`\\d\\d,\\d{3} indices by ${SCALE_NODES} nodes`));
  await expect(page.getByTestId('grid-summary')).toContainText('Zoomed out');
  // The scale label says what a row stands for, with a tooltip that explains the aggregation.
  await expect(page.getByTestId('grid-scale')).toContainText(/each row = [\d,]+ indices/);
  await expect(page.getByTestId('grid-scale')).toHaveAttribute('title', /aggregate of their shards/);
  await page.emulateMedia({ colorScheme: 'light' });
  await shot(page, 'grid-overview-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.waitForTimeout(300);
  await shot(page, 'grid-overview-dark');
  await page.emulateMedia({ colorScheme: 'light' });

  // zoom in step by step: K shrinks, finally single indices
  let last = s0.K;
  let reachedSlice = false;
  for (let i = 0; i < 12 && !reachedSlice; i++) {
    await zoomAt(page, 0.3, 0.15, -100, 1);
    const s = await waitGridComplete(page);
    expect(s.K).toBeLessThanOrEqual(last);
    expect(s.heldTiles).toBeLessThanOrEqual(50_000);
    expect(s.heldCells).toBeLessThanOrEqual(20_000);
    last = s.K;
    reachedSlice = s.mode === 'slice';
  }
  expect(reachedSlice).toBe(true);
  await expect(page.getByTestId('grid-view')).toHaveAttribute('data-mode', 'slice');
  await expect(page.getByTestId('grid-summary')).toContainText('Zoomed in');
  await page.emulateMedia({ colorScheme: 'light' });
  await shot(page, 'grid-slice-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.waitForTimeout(300);
  await shot(page, 'grid-slice-dark');
  await page.emulateMedia({ colorScheme: 'light' });

  // zoom out again
  await zoomAt(page, 0.3, 0.15, 100, 12);
  const out = await waitGridComplete(page);
  expect(out.mode).toBe('aggregate');
  expect(out.t).toBe(0);
});

test('hover shows a tooltip with the shard list; click opens the panel; arrow keys move the selection', async ({ page }) => {
  await login(page);
  await openGrid(page);
  await page.getByTestId('zoom-slider').fill('1000');
  await waitGridComplete(page);
  expect((await gridState(page)).mode).toBe('slice');

  // find a cell that holds shards: scan a few points
  let found = false;
  for (let fy = 0.05; fy < 0.9 && !found; fy += 0.1) {
    for (let fx = 0.05; fx < 0.95 && !found; fx += 0.08) {
      const p = await cellAreaPoint(page, fx, fy);
      await page.mouse.move(p.x, p.y);
      const tip = page.getByTestId('grid-tooltip');
      await expect(tip).toBeVisible();
      if ((await tip.innerText()).includes('shard cop')) found = true;
    }
  }
  expect(found).toBe(true);
  const tip = page.getByTestId('grid-tooltip');
  await expect(tip).toContainText('Node:');
  await expect(tip.locator('li').first()).toBeVisible(); // shard list loaded lazily
  await shot(page, 'grid-tooltip');

  // click selects and opens the side panel with the index's shards
  await page.mouse.down();
  await page.mouse.up();
  const panel = page.getByTestId('shard-panel');
  await expect(panel).toBeVisible();
  await expect(panel.locator('table tbody tr').first()).toBeVisible();
  await expect(panel.locator('h2')).toContainText('logs-');
  await shot(page, 'grid-panel');

  // arrow keys move the selection and the announcement changes
  const before = await page.getByTestId('grid-announce').innerText();
  await scrollerOf(page).focus();
  await page.keyboard.press('ArrowDown');
  await expect.poll(async () => page.getByTestId('grid-announce').innerText()).not.toBe(before);
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('Escape');
  await expect(panel).toBeHidden();
});

test('the filter narrows the grid and is shared with the Indices tab; "Open as table" keeps it', async ({ page }) => {
  await login(page);
  await openGrid(page);
  const all = (await gridState(page)).matched!;
  await page.getByTestId('grid-filter').fill('logs-nginx*');
  await expect(page.getByTestId('grid-summary')).toContainText(/of 5\d,\d{3} indices|of \d+,\d{3} indices/);
  const s = await waitGridComplete(page);
  expect(s.matched).toBeGreaterThan(0);
  expect(s.matched).toBeLessThan(all);
  const matched = s.matched!;
  await page.getByTestId('open-as-table').click();
  await expect(page).toHaveURL(/\/indices$/);
  await waitForRows(page);
  expect((await counts(page)).matched).toBe(matched);
  expect((await firstRowNames(page, 1))[0]).toMatch(/^logs-nginx/);
  // and back: the grid keeps the filter
  await page.getByRole('link', { name: 'Overview', exact: true }).click();
  const s2 = await waitGridComplete(page);
  expect(s2.matched).toBe(matched);
  // reset restores everything
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect.poll(async () => (await gridState(page)).matched).toBe(all);
});

test('allocation badge: change with confirmation, highlighted when not "all", reset', async ({ page }) => {
  await login(page);
  await openGrid(page);
  const badge = page.getByTestId('allocation-badge');
  await expect(badge).toContainText('all');
  await badge.click();
  await page.getByRole('menuitem', { name: 'none' }).click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toContainText('No shard of any index can be allocated');
  await expect(dlg).toContainText('cluster.routing.allocation.enable');
  await dlg.getByTestId('confirm-ok').click();
  await expect(badge).toContainText('none');
  await expect(badge).toHaveClass(/restricted/);
  await shot(page, 'grid-allocation-none');
  await badge.click();
  await page.getByRole('menuitem', { name: 'reset to default' }).click();
  await page.getByTestId('confirm-dialog').getByTestId('confirm-ok').click();
  await expect(badge).toContainText('all');
  await expect(badge).not.toHaveClass(/restricted/);
});

test('the grid follows the snapshot: a change made elsewhere shows after a refresh', async ({ page }) => {
  await login(page);
  await openGrid(page);
  await page.getByTestId('grid-filter').fill('*warehouse*');
  await expect(page.getByTestId('grid-summary')).toContainText(/of [\d,]+ indices/);
  const s0 = await waitGridComplete(page);
  const matched = s0.matched!;
  expect(matched).toBeGreaterThan(2);

  // a refresh without any change keeps the same version and fetches no chunk again, only the probe
  const urls: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/grid')) urls.push(r.url());
  });
  await page.getByRole('button', { name: 'Refresh now' }).click();
  await expect.poll(() => urls.length).toBeGreaterThan(0);
  await page.waitForTimeout(500);
  expect(urls.every((u) => u.includes('limit=1&'))).toBe(true);

  // delete one index through the API as if somebody else did it
  const list = await page.request.get(`./api/c/${CLUSTER}/indices?q=*warehouse*&limit=1&offset=0`);
  const victim = ((await list.json()) as { rows: { name: string }[] }).rows[0]!.name;
  const del = await page.request.post(`./api/c/${CLUSTER}/indices/ops`, {
    headers: { 'X-Requested-With': 'aperio' },
    data: { action: 'delete', target: { names: [victim] }, params: {} },
  });
  expect(del.ok()).toBe(true);
  await page.getByRole('button', { name: 'Refresh now' }).click();
  await expect.poll(async () => (await gridState(page)).matched, { timeout: 20_000 }).toBe(matched - 1);
  await waitGridComplete(page);
  await expect(page.getByTestId('grid-summary')).toContainText(`${(matched - 1).toLocaleString('en-US')} of`);
});
