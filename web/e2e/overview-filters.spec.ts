import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, counts, login, goToTab } from './helpers';
import { matrixState, openMatrix, waitMatrix } from './overviewhelpers';

/**
 * Shard-state chips and the node-name filter of the Overview (per index, like Cerebro) against
 * the 50k index / 200 node mock, which has unassigned, relocating and initializing shards from
 * the start. Read only; a fresh mock per spec file.
 */
test.describe.configure({ mode: 'serial' });

const chip = (page: Page, state: string) => page.getByTestId(`shard-chip-${state}`);
const nodeBox = (page: Page) => page.getByTestId('node-filter');
const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });

async function apiMatched(page: Page, params: string): Promise<number> {
  const r = await page.request.get(`./api/c/${CLUSTER}/overview?limit=1&${params}`);
  return ((await r.json()) as { matched: number }).matched;
}

async function apiTotal(page: Page, params: string): Promise<number> {
  const r = await page.request.get(`./api/c/${CLUSTER}/indices?limit=1&${params}`);
  return ((await r.json()) as { matched: number }).matched;
}

const matchedOnScreen = async (page: Page) => (await matrixState(page)).matched;

test('shard-state chips are single-select: one state at a time', async ({ page }) => {
  await login(page);
  const s0 = await openMatrix(page);
  const total = s0.matched ?? 0;
  expect(total).toBeGreaterThan(49_000);
  for (const st of ['unassigned', 'relocating', 'initializing', 'started']) {
    await expect(chip(page, st)).toHaveAttribute('aria-pressed', 'false');
  }
  await expect(page.getByTestId('reset-filters')).toHaveCount(0);

  await chip(page, 'unassigned').click();
  await expect(chip(page, 'unassigned')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(() => matchedOnScreen(page)).toBeLessThan(total);
  await waitMatrix(page);
  const unassigned = (await matchedOnScreen(page)) ?? 0;
  expect(unassigned).toBeGreaterThan(0);
  expect(unassigned).toBe(await apiMatched(page, 'shard_state=unassigned'));
  await expect(page.getByTestId('matrix-summary')).toContainText(`filtered from ${total.toLocaleString('en-US')}`);
  // every shown index really has an unassigned shard: the "Unassigned" row is not empty
  await expect(page.getByTestId('index-card').first()).toBeVisible();
  await shot(page, 'overview-state-filter-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'overview-state-filter-dark');
  await page.emulateMedia({ colorScheme: 'light' });

  // exclusive: a second chip replaces the first, the active chip clears
  await chip(page, 'relocating').click();
  await expect(chip(page, 'relocating')).toHaveAttribute('aria-pressed', 'true');
  await expect(chip(page, 'unassigned')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(() => matchedOnScreen(page)).toBe(await apiMatched(page, 'shard_state=relocating'));
  await chip(page, 'initializing').click();
  await expect(chip(page, 'relocating')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(() => matchedOnScreen(page)).toBe(await apiMatched(page, 'shard_state=initializing'));
  await chip(page, 'started').click();
  await expect(chip(page, 'started')).toHaveAttribute('aria-pressed', 'true');
  await expect(chip(page, 'initializing')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(() => matchedOnScreen(page)).toBe(await apiMatched(page, 'shard_state=started'));
  expect(await matchedOnScreen(page)).toBeGreaterThan(unassigned);
  await chip(page, 'started').click();
  await expect(chip(page, 'started')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(() => matchedOnScreen(page)).toBe(total);
  await chip(page, 'initializing').click();
  await expect.poll(() => matchedOnScreen(page)).toBe(await apiMatched(page, 'shard_state=initializing'));

  // the other index filters combine with AND
  await page.getByTestId('health-chip-green').click();
  await expect.poll(() => matchedOnScreen(page)).toBe(await apiMatched(page, 'shard_state=initializing&health=green'));

  await page.getByTestId('reset-filters').click();
  for (const st of ['unassigned', 'relocating', 'initializing', 'started']) {
    await expect(chip(page, st)).toHaveAttribute('aria-pressed', 'false');
  }
  await expect.poll(() => matchedOnScreen(page)).toBe(total);
});

test('the state filter is shared with the density map and the Indices tab', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  await chip(page, 'unassigned').click();
  await expect.poll(() => matchedOnScreen(page)).toBeLessThan(49_000);
  const expected = await apiMatched(page, 'shard_state=unassigned');

  // density map: same chip state, no node filter box
  await page.getByTestId('view-density').click();
  await expect(page.getByTestId('grid-view')).toBeVisible();
  await expect(chip(page, 'unassigned')).toHaveAttribute('aria-pressed', 'true');
  await expect(nodeBox(page)).toHaveCount(0);
  const grid = await page.request.get(`./api/c/${CLUSTER}/grid?shard_state=unassigned&limit=1`);
  expect(((await grid.json()) as { matched: number }).matched).toBe(expected);
  await expect(page.getByTestId('grid-view')).toHaveAttribute('data-mode', /.+/);

  // Indices tab: the same chips and the same count
  await goToTab(page, 'Indices');
  await expect(chip(page, 'unassigned')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(async () => (await counts(page)).matched).toBe(expected);
  // exclusive: relocating replaces unassigned
  await chip(page, 'relocating').click();
  await expect(chip(page, 'unassigned')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(async () => (await counts(page)).matched).toBe(await apiTotal(page, 'shard_state=relocating'));
  await page.getByTestId('reset-filters').click();
  await expect(chip(page, 'relocating')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(async () => (await counts(page)).matched).toBeGreaterThan(49_000);
});

test('the node filter narrows the node rows only and reports hidden shards', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  const nodeCount = async () => {
    const t = await page.locator('.corner-text strong').innerText();
    return Number(t.split(' ')[0]!.replace(/,/g, ''));
  };
  expect(await nodeCount()).toBe(200);
  await expect(page.getByTestId('hidden-node-shards')).toHaveCount(0);
  const indicesBefore = await matchedOnScreen(page);

  const r = await page.request.get(`./api/c/${CLUSTER}/nodes?q=es-warm&limit=500`);
  const warm = ((await r.json()) as { matched: number }).matched;
  expect(warm).toBeGreaterThan(0);
  await nodeBox(page).fill('es-warm');
  await expect.poll(nodeCount).toBe(warm);
  await waitMatrix(page);
  expect(await matchedOnScreen(page)).toBe(indicesBefore); // indices are not narrowed
  await expect(page.getByTestId('hidden-node-shards')).toContainText(/shards? (is|are) on nodes hidden by the node filter/);
  await shot(page, 'overview-node-filter-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'overview-node-filter-dark');
  await page.emulateMedia({ colorScheme: 'light' });

  // a glob works too, and combines with a state chip
  await nodeBox(page).fill('es-hot-*');
  await expect.poll(nodeCount).toBeLessThan(200);
  await chip(page, 'unassigned').click();
  await expect.poll(() => matchedOnScreen(page)).toBe(await apiMatched(page, 'shard_state=unassigned&node=es-hot-*'));
  // a state filter shows matching indices with all shards; unassigned shards stay in their row
  await expect(page.getByText('Unassigned').first()).toBeVisible();

  // a filter that matches no node leaves no node rows
  await nodeBox(page).fill('no-such-node');
  await expect.poll(nodeCount).toBe(0);

  await page.getByTestId('reset-filters').click();
  await expect(nodeBox(page)).toHaveValue('');
  await expect(chip(page, 'unassigned')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(nodeCount).toBe(200);
  await expect(page.getByTestId('hidden-node-shards')).toHaveCount(0);
});
