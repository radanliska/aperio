import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, MIN_INDICES, SCALE_NODES, counts, login, waitForRows, goToTab } from './helpers';
import { cardNames, cards, matrixScroller, matrixState, openMatrix, scrollMatrix, scrollToSquares, summaryNumbers, waitMatrix } from './overviewhelpers';
import { waitGridComplete } from './gridhelpers';

/**
 * The Cerebro-style Overview ("Shards" view, the default): node rows down the side, a page of
 * index columns across, shard squares in the cells, arrows and keys to page. Runs against the 50k
 * index / 200 node mock; it deletes a few indices at the end (a fresh mock per spec file).
 */
test.describe.configure({ mode: 'serial' });

const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });

/** The number of indices the Indices tab and the API say exist right now. */
async function apiTotal(page: Page): Promise<number> {
  const r = await page.request.get(`./api/c/${CLUSTER}/summary`);
  return ((await r.json()) as { counts: { indices: number } }).counts.indices;
}

test('the default view draws nodes x indices with numbered shard squares, light and dark', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}`);
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/grid$`)); // the route name is unchanged
  await expect(page.getByTestId('view-shards')).toHaveAttribute('aria-pressed', 'true');
  const s = await waitMatrix(page);
  expect(s.size).toBeGreaterThanOrEqual(5);
  expect(s.size).toBeLessThanOrEqual(40);
  expect(s.matched).toBeGreaterThan(MIN_INDICES - 1_000);
  expect(s.rows).toBe(SCALE_NODES + 1); // 200 nodes plus the "Unassigned" row
  expect(s.renderedRows).toBeLessThan(40); // virtualized vertically
  expect(await cards(page).count()).toBe(s.size);

  // the header cards: name, health marker, docs, size, shards and replicas, an actions menu
  const card = cards(page).first();
  await expect(card.locator('.iname')).toHaveAttribute('title', /.+/);
  await expect(card).toContainText(/docs/);
  await expect(card).toContainText(/\d+ shards?, \d+ replicas?/);
  await expect(card.getByTestId('index-menu-button')).toBeVisible();

  // the left column: the Unassigned row first, then node cards with master star, roles, mini bars
  await expect(page.getByTestId('unassigned-row')).toContainText('Unassigned');
  const nodeRow = page.getByTestId('node-row').first();
  await expect(nodeRow).toContainText('es-cold-001');
  await expect(nodeRow).toContainText('10.0.0.');
  await expect(nodeRow.locator('.bar')).toHaveCount(3);
  await expect(nodeRow.locator('.role').first()).toBeVisible();
  await page.getByTestId('node-row').first().scrollIntoViewIfNeeded();
  expect(await page.locator('[data-testid="node-row"] .star').count()).toBe(0); // the master is further down

  // squares carry the shard number; a primary has a bold border, a replica a thin one
  await scrollToSquares(page);
  const sq = page.locator('[data-sq]').first();
  await expect(sq).toHaveText(/^\d+$/);
  const primary = page.locator('.sq.p').first();
  const replica = page.locator('.sq:not(.p):not(.more)').first();
  if ((await primary.count()) > 0 && (await replica.count()) > 0) {
    const bw = async (l: typeof primary) => l.evaluate((el) => parseFloat(getComputedStyle(el).borderTopWidth));
    expect(await bw(primary)).toBeGreaterThan(await bw(replica));
  }

  // a page that shows every state: red indices have unassigned primaries (the Unassigned row)
  await page.getByRole('group', { name: 'Health filter' }).getByRole('button', { name: /red/ }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBeLessThan(200);
  await waitMatrix(page);
  await scrollMatrix(page, 0);
  await expect(page.getByTestId('unassigned-row').locator('.sq.s3').first()).toBeVisible();
  await expect(page.getByTestId('unassigned-row')).toContainText(/\d+ shards? on this page/);
  await page.emulateMedia({ colorScheme: 'light' });
  await shot(page, 'overview-shards-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.waitForTimeout(300);
  await shot(page, 'overview-shards-dark');
  await page.emulateMedia({ colorScheme: 'light' });
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBeGreaterThan(49_000);
});

test('paging with the arrows, the keyboard, first and last; the summary and page numbers follow', async ({ page }) => {
  await login(page);
  const s0 = await openMatrix(page);
  const size = s0.size;
  const matched = s0.matched!;
  const pages = Math.ceil(matched / size);
  const first = await cardNames(page);
  expect(first).toHaveLength(size);
  expect(await summaryNumbers(page)).toEqual({ first: 1, last: size, matched });
  await expect(page.getByTestId('matrix-page')).toContainText(`page 1 of ${pages.toLocaleString('en-US')}`);
  await expect(page.getByTestId('page-prev')).toBeDisabled();
  await expect(page.getByTestId('page-first')).toBeDisabled();
  await expect(page.getByTestId('page-prev')).toHaveAttribute('aria-label', 'Previous page of indices');
  await expect(page.getByTestId('page-next')).toHaveAttribute('aria-label', 'Next page of indices');

  // next arrow
  await page.getByTestId('page-next').click();
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(size + 1);
  await waitMatrix(page);
  const second = await cardNames(page);
  expect(second).toHaveLength(size);
  expect(second.some((n) => first.includes(n))).toBe(false);
  await expect(page.getByTestId('matrix-page')).toContainText(`page 2 of`);
  await expect(page.getByTestId('matrix-announce')).toContainText(/Page 2 of/); // live region
  // previous arrow
  await page.getByTestId('page-prev').click();
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(1);
  expect(await cardNames(page)).toEqual(first);

  // keyboard on the focused matrix: Right/Left and PageDown/PageUp page, End and Home jump
  await matrixScroller(page).focus();
  await page.keyboard.press('ArrowRight');
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(size + 1);
  await page.keyboard.press('ArrowRight');
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(2 * size + 1);
  await page.keyboard.press('ArrowLeft');
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(size + 1);
  await page.keyboard.press('PageDown');
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(2 * size + 1);
  await page.keyboard.press('PageUp');
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(size + 1);
  await page.keyboard.press('End');
  await expect.poll(async () => (await summaryNumbers(page)).last).toBe(matched);
  await expect(page.getByTestId('page-next')).toBeDisabled();
  await expect(page.getByTestId('page-last')).toBeDisabled();
  const lastCount = matched - (pages - 1) * size;
  expect(await cards(page).count()).toBe(lastCount);
  await expect(page.getByTestId('matrix-page')).toContainText(`page ${pages.toLocaleString('en-US')} of ${pages.toLocaleString('en-US')}`);
  await page.keyboard.press('ArrowRight'); // past the end: nothing happens
  await page.waitForTimeout(150);
  expect((await summaryNumbers(page)).last).toBe(matched);
  await page.keyboard.press('Home');
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(1);

  // first and last buttons
  await page.getByTestId('page-last').click();
  await expect.poll(async () => (await summaryNumbers(page)).last).toBe(matched);
  await page.getByTestId('page-first').click();
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(1);

  // the page is remembered when the tab is left and entered again
  await page.getByTestId('page-next').click();
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(size + 1);
  await page.getByRole('link', { name: 'Nodes', exact: true }).click();
  await expect(page).toHaveURL(/\/nodes$/);
  await page.getByRole('link', { name: 'Overview', exact: true }).click();
  await waitMatrix(page);
  expect((await summaryNumbers(page)).first).toBe(size + 1);
});

test('a filter or a new order resets to page 1 and feeds the paging; it is shared with the Indices tab', async ({ page }) => {
  await login(page);
  const s0 = await openMatrix(page);
  await page.getByTestId('page-next').click();
  await page.getByTestId('page-next').click();
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(2 * s0.size + 1);

  await page.getByTestId('grid-filter').fill('logs-nginx*');
  await expect.poll(async () => (await matrixState(page)).matched).toBeLessThan(s0.matched!);
  await waitMatrix(page);
  const filtered = await summaryNumbers(page);
  expect(filtered.first).toBe(1); // back on page 1
  expect(filtered.matched).toBeGreaterThan(s0.size * 3);
  expect((await cardNames(page))[0]).toMatch(/^logs-nginx/);
  await expect(page.getByTestId('matrix-summary')).toContainText('filtered from');
  await expect(page.getByTestId('matrix-page')).toContainText('page 1 of');

  // page on inside the filter, then change a chip: page 1 again
  await page.getByTestId('page-next').click();
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(s0.size + 1);
  await page.getByRole('group', { name: 'Health filter' }).getByRole('button', { name: /green/ }).click();
  await expect.poll(async () => (await summaryNumbers(page)).first).toBe(1);
  await page.getByRole('group', { name: 'Health filter' }).getByRole('button', { name: /green/ }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBe(filtered.matched);

  // sort by docs, biggest first: the first card has more documents than the last
  await page.getByLabel('Order rows by').selectOption('docs');
  await page.getByRole('button', { name: /switch to descending/ }).click();
  const docsOnPage = () =>
    page.locator('[data-testid="index-card"] .istat[title$="documents"]').evaluateAll((els) =>
      els.map((e) => Number((e.getAttribute('title') ?? '').replace(/[^0-9]/g, ''))),
    );
  await expect
    .poll(async () => {
      const docs = await docsOnPage();
      return docs.length > 2 && docs.every((d, i) => i === 0 || docs[i - 1]! >= d) && docs[0]! > 0;
    })
    .toBe(true);
  expect((await summaryNumbers(page)).first).toBe(1);

  // the filter is the Indices tab's filter, and the counts agree
  await goToTab(page, 'Indices');
  await waitForRows(page);
  expect((await counts(page)).matched).toBe(filtered.matched);
  await page.getByRole('link', { name: 'Overview', exact: true }).click();
  await waitMatrix(page);
  expect((await matrixState(page)).matched).toBe(filtered.matched);
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBe(s0.matched);

  // nothing matches: an explanation, a way out, no matrix
  await page.getByTestId('grid-filter').fill('zzz-no-such-index-zzz');
  await expect(page.getByTestId('matrix-empty')).toContainText('No index matches the filter');
  await expect(cards(page)).toHaveCount(0);
  await page.getByTestId('matrix-empty').getByRole('button', { name: 'Reset filters' }).click();
  await waitMatrix(page);
});

test('the index header menu: actions with their confirmations, nothing is deleted', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  const before = await apiTotal(page);
  const name = (await cardNames(page))[0]!;
  const card = cards(page).first();

  await card.getByTestId('index-menu-button').click();
  const menu = page.getByTestId('index-menu');
  await expect(menu).toBeVisible();
  const items = await menu.getByRole('menuitem').allInnerTexts();
  expect(items).toEqual(['Open', 'Close', 'Delete', 'Refresh', 'Flush', 'Force merge', 'Clear cache', 'Details']);
  await expect(menu.getByRole('menuitem', { name: 'Open' })).toBeDisabled(); // the index is open
  await shot(page, 'overview-menu');

  // Delete: the typed word is required; cancelling changes nothing
  await menu.getByRole('menuitem', { name: 'Delete' }).click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toBeVisible();
  await expect(dlg).toContainText('Delete 1 index');
  await expect(dlg).toContainText(name);
  await expect(dlg.getByTestId('confirm-ok')).toBeDisabled();
  await dlg.getByTestId('confirm-phrase').fill('delet');
  await expect(dlg.getByTestId('confirm-ok')).toBeDisabled();
  await dlg.getByTestId('confirm-cancel').click();
  await expect(dlg).toBeHidden();

  // Close and Force merge are confirmed too; Escape closes the menu
  for (const action of ['Close', 'Force merge']) {
    await card.getByTestId('index-menu-button').click();
    await page.getByTestId('index-menu').getByRole('menuitem', { name: action, exact: true }).click();
    await expect(page.getByTestId('confirm-dialog')).toBeVisible();
    await page.getByTestId('confirm-cancel').click();
    await expect(page.getByTestId('confirm-dialog')).toBeHidden();
  }
  await card.getByTestId('index-menu-button').click();
  await expect(page.getByTestId('index-menu')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('index-menu')).toBeHidden();
  // a click elsewhere closes it as well
  await card.getByTestId('index-menu-button').click();
  await page.getByTestId('matrix-summary').click();
  await expect(page.getByTestId('index-menu')).toBeHidden();

  // a harmless action runs at once: Refresh reports its result
  await card.getByTestId('index-menu-button').click();
  await page.getByTestId('index-menu').getByRole('menuitem', { name: 'Refresh' }).click();
  await expect(page.getByTestId('confirm-dialog')).toHaveCount(0);
  await expect(page.getByTestId('op-summary')).toContainText('Refreshed 1 of 1 index');
  await page.getByTestId('op-close').click();
  await expect(page.getByTestId('op-run-dialog')).toBeHidden();

  // Details leads to the index route
  await card.getByTestId('index-menu-button').click();
  await page.getByTestId('menu-details').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/${encodeURIComponent(name).replace(/\./g, '\\.')}`));
  await page.goBack();
  await waitMatrix(page);

  expect(await apiTotal(page)).toBe(before);
});

test('closed indices carry a closed marker and no shards; the menu offers Open', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  await page.getByRole('group', { name: 'Status filter' }).getByRole('button', { name: 'close' }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBeLessThan(500);
  await waitMatrix(page);
  await expect(page.getByTestId('closed-badge').first()).toBeVisible();
  expect(await page.getByTestId('closed-badge').count()).toBe(await cards(page).count());
  await scrollMatrix(page, 2000);
  await expect(page.locator('[data-sq]')).toHaveCount(0);
  await cards(page).first().getByTestId('index-menu-button').click();
  const menu = page.getByTestId('index-menu');
  await expect(menu.getByRole('menuitem', { name: 'Open' })).toBeEnabled();
  await expect(menu.getByRole('menuitem', { name: 'Close' })).toBeDisabled();
  await expect(menu.getByRole('menuitem', { name: 'Refresh' })).toBeDisabled();
  await shot(page, 'overview-closed');
  await page.keyboard.press('Escape');
});

test('hovering a square shows its details; clicking one opens the shard panel; the cursor and Enter work too', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  await scrollToSquares(page);
  const sq = page.locator('[data-sq]:not(.more)').first();
  await sq.hover();
  const tip = page.getByTestId('matrix-tooltip');
  await expect(tip).toBeVisible();
  await expect(tip).toContainText(/Shard \d+: (primary|replica), \w+/);
  await expect(tip).toContainText('Docs:');
  await expect(tip).toContainText('Node: es-');

  // click: the side panel lists the shards of that index and offers the relocation
  const nodeName = (await sq.evaluate((el) => el.closest('.row')?.getAttribute('data-node'))) ?? '';
  expect(nodeName).toMatch(/^es-/);
  await sq.click();
  const panel = page.getByTestId('shard-panel');
  await expect(panel).toBeVisible();
  await expect(panel.locator('table tbody tr').first()).toBeVisible();
  await expect(panel.locator('h2')).not.toBeEmpty();
  await expect(panel.locator('tr.here')).not.toHaveCount(0); // the clicked node's shards are marked
  await expect(panel.getByTestId('relocate-btn').first()).toBeVisible();
  await shot(page, 'overview-panel');
  await panel.getByRole('button', { name: 'Close panel' }).click();
  await expect(panel).toBeHidden();

  // the keyboard: Up/Down move the cursor, Shift+Left/Right move it across, Enter opens the panel
  await matrixScroller(page).focus();
  await page.keyboard.press('ArrowDown'); // first press places the cursor
  await page.keyboard.press('ArrowDown');
  await expect(page.getByTestId('matrix-cursor')).toBeVisible();
  const before = await page.getByTestId('matrix-announce').innerText();
  await page.keyboard.press('Shift+ArrowRight');
  await expect.poll(async () => page.getByTestId('matrix-announce').innerText()).not.toBe(before);
  expect(await page.getByTestId('matrix-announce').innerText()).toMatch(/Index .+ on (node|no node)/);
  await page.keyboard.press('Enter');
  await expect(panel).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(panel).toBeHidden();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('matrix-cursor')).toHaveCount(0);

  // an unassigned square (red indices): the tooltip names the reason once the shard list loaded
  await page.getByRole('group', { name: 'Health filter' }).getByRole('button', { name: /red/ }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBeLessThan(200);
  await waitMatrix(page);
  await scrollMatrix(page, 0);
  const un = page.getByTestId('unassigned-row').locator('.sq.s3').first();
  await un.hover();
  await expect(tip).toContainText('Node: none (unassigned)');
  await expect(tip).toContainText(/Reason: [A-Z_]+/, { timeout: 5000 });
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBeGreaterThan(49_000);
});

test('the density map is a second view behind a toggle; the choice is remembered', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  const toggle = page.getByRole('group', { name: 'Overview view' });
  await expect(toggle.getByRole('button', { name: 'Shards' })).toHaveAttribute('aria-pressed', 'true');
  await expect(toggle.getByTestId('view-density')).toHaveAttribute('title', /thousands of indices/);

  await toggle.getByRole('button', { name: 'Density map' }).click();
  await waitGridComplete(page);
  await expect(page.getByTestId('grid-view')).toBeVisible();
  await expect(page.getByTestId('grid-scale')).toContainText('each row =');
  await expect(page.getByTestId('grid-scale')).not.toContainText('per row');
  await page.reload();
  await expect(page.getByTestId('view-density')).toHaveAttribute('aria-pressed', 'true'); // remembered
  await waitGridComplete(page);
  // the filter is shared by both views
  await page.getByTestId('grid-filter').fill('logs-nginx*');
  await expect.poll(async () => (await page.getByTestId('grid-summary').innerText()).includes(' of ')).toBe(true);

  await toggle.getByRole('button', { name: 'Shards' }).click();
  await waitMatrix(page);
  expect((await cardNames(page))[0]).toMatch(/^logs-nginx/);
  await page.reload();
  await expect(page.getByTestId('view-shards')).toHaveAttribute('aria-pressed', 'true');
  await waitMatrix(page); // the filter is view state, not a preference: a reload starts unfiltered
  expect((await matrixState(page)).matched).toBeGreaterThan(40_000);
});

test('the page size follows the window width', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);
  const s = await openMatrix(page);
  expect(s.size).toBeGreaterThanOrEqual(8);
  expect(s.colW).toBeGreaterThanOrEqual(110);
  expect(s.colW).toBeLessThanOrEqual(135);

  await page.setViewportSize({ width: 1000, height: 900 });
  await expect.poll(async () => (await matrixState(page)).size).toBeLessThan(s.size);
  await waitMatrix(page);
  const narrow = await matrixState(page);
  expect(await cards(page).count()).toBe(narrow.size);
  expect(narrow.size).toBeGreaterThanOrEqual(5);
  expect(narrow.size * narrow.colW + 252 + 40).toBeLessThanOrEqual(1000);
  expect((await summaryNumbers(page)).last).toBe(narrow.size);
  await expect(page.getByTestId('shard-matrix')).toHaveAttribute('data-page-size', String(narrow.size));

  await page.setViewportSize({ width: 1900, height: 900 });
  await expect.poll(async () => (await matrixState(page)).size).toBeGreaterThan(s.size);
  await waitMatrix(page);
  expect(await cards(page).count()).toBe((await matrixState(page)).size);

  // very narrow: at least 5 columns, the matrix scrolls sideways instead of squeezing
  await page.setViewportSize({ width: 640, height: 900 });
  await expect.poll(async () => (await matrixState(page)).size).toBe(5);
  await waitMatrix(page);
  expect(await matrixScroller(page).evaluate((el) => el.scrollWidth > el.clientWidth)).toBe(true);
  await shot(page, 'overview-narrow');

  // the first index of the page stays on the page when the size changes
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect.poll(async () => (await matrixState(page)).size).toBe(s.size);
  await waitMatrix(page);
  expect((await summaryNumbers(page)).first).toBe(1);
});

test('a snapshot change refreshes the page in place; a page that vanished clamps to the last one', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  await page.getByTestId('grid-filter').fill('logs-nginx*');
  await expect.poll(async () => (await matrixState(page)).matched).toBeLessThan(MIN_INDICES / 5);
  await waitMatrix(page);

  // a refresh without a change keeps the page, and the matrix never blanks out while it runs
  await page.getByTestId('page-next').click();
  await expect.poll(async () => (await matrixState(page)).offset).toBeGreaterThan(0);
  await waitMatrix(page);
  const offset = (await matrixState(page)).offset;
  const names = await cardNames(page);
  let blanked = false;
  await page.getByRole('button', { name: 'Refresh now' }).click();
  for (let i = 0; i < 15; i++) {
    if ((await cards(page).count()) === 0) blanked = true;
    await page.waitForTimeout(30);
  }
  expect(blanked).toBe(false);
  await waitMatrix(page);
  expect((await matrixState(page)).offset).toBe(offset);
  expect(await cardNames(page)).toEqual(names);

  // go to the last page and delete exactly the indices on it (through the API, as somebody else would)
  await matrixScroller(page).focus();
  await page.keyboard.press('End');
  await expect.poll(async () => (await matrixState(page)).offset).toBeGreaterThan(offset);
  await waitMatrix(page);
  const before = await matrixState(page);
  const lastNames = await cardNames(page);
  expect(lastNames.length).toBeGreaterThan(0);
  const del = await page.request.post(`./api/c/${CLUSTER}/indices/ops`, {
    headers: { 'X-Requested-With': 'aperio' },
    data: { action: 'delete', target: { names: lastNames }, params: {} },
  });
  expect(del.ok()).toBe(true);
  await page.getByRole('button', { name: 'Refresh now' }).click();
  await expect.poll(async () => (await matrixState(page)).matched, { timeout: 20_000 }).toBe(before.matched! - lastNames.length);
  await waitMatrix(page);
  const after = await matrixState(page);
  expect(after.offset).toBe(before.offset - before.size); // the last page that still exists
  expect(await cards(page).count()).toBe(before.size);
  const s = await summaryNumbers(page);
  expect(s.last).toBe(s.matched);
  expect(await cardNames(page)).not.toContain(lastNames[0]);
  await page.getByRole('button', { name: 'Reset filters' }).click();
});
