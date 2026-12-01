import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';
import { waitGridComplete } from './gridhelpers';

/**
 * Rates and Hot spots (`#/c/<id>/ops/rates` and `.../ops/hotspots`), the rate chips of the
 * overview, the node list, and the node and index details, and the "Color by" layers of the density
 * map, against the mock with 600 indices and 12 nodes (scripts/e2e.sh group `rates-hotspots`). The
 * mock derives growing counters from the time since it started (node 0 is the busiest), and the
 * server samples them only while someone has a page open, so every test waits until the second
 * sample is there instead of sleeping. Only shapes and orderings are asserted, never rates.
 */
test.describe.configure({ mode: 'serial' });

const refreshBtn = (page: Page) => page.getByRole('button', { name: 'Refresh', exact: true });

/** Clicks Refresh until `ready()` holds (the server needs two samples, and may keep a minimum gap between them). */
async function refreshUntil(page: Page, ready: () => Promise<boolean>): Promise<void> {
  await expect
    .poll(
      async () => {
        if (await ready()) return true;
        if (await refreshBtn(page).isEnabled()) await refreshBtn(page).click();
        await page.waitForTimeout(500);
        return await ready();
      },
      { timeout: 60_000, intervals: [300] },
    )
    .toBe(true);
}

async function openRates(page: Page): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/ops/rates`);
  await expect(page.getByTestId('rates-panel')).toBeVisible();
}

test('the density map colors by state, size, and indexing rate, with the legend and the not-ready note', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await page.getByTestId('view-density').click();
  await waitGridComplete(page);
  const metric = page.getByTestId('grid-metric');
  await expect(metric).toBeVisible();
  await expect(metric.locator('option')).toHaveText(['State', 'Size', 'Indexing rate']);
  await expect(metric).toHaveValue('state');
  await expect(page.getByTestId('grid-metric-legend')).toHaveCount(0);
  await expect(page.getByTestId('grid-legend')).toContainText('Shard cells');

  await metric.selectOption('size');
  const legend = page.getByTestId('grid-metric-legend');
  await expect(legend).toBeVisible();
  await expect(legend).toContainText('Size');
  await expect(legend).toContainText('logarithmic');
  await expect(page.getByTestId('grid-metric-note')).toContainText('Stored data');

  await metric.selectOption('rate');
  const note = page.getByTestId('grid-metric-note');
  await expect(note).toBeVisible();
  // the first sample has no rates: the note says so and the state colors stay; later the rate legend replaces them
  if ((await note.innerText()).includes('appear after the second refresh')) {
    await expect(legend).toHaveCount(0);
    await expect(page.getByTestId('grid-legend')).toContainText('Shard cells');
  }
  await expect(legend).toBeVisible({ timeout: 60_000 });
  await expect(legend).toContainText('Indexing rate');
  await expect(legend).toContainText('docs/s');
  await expect(note).toContainText('Indexing rate (docs/s), averaged over');

  await metric.selectOption('state');
  await expect(legend).toHaveCount(0);
  await expect(page.getByTestId('grid-metric-note')).toHaveCount(0);
});

test('rates: totals, per-node bars, the node link, and the node pager text', async ({ page }) => {
  await login(page);
  await openRates(page);
  for (const id of ['indexing', 'search', 'get', 'delete']) await expect(page.getByTestId(`rates-card-${id}`)).toBeVisible();
  await expect(page.getByTestId('rates-card-indexing')).toContainText('Indexing');
  await expect(page.getByTestId('rates-card-search')).toContainText('Search queries');
  const wait = page.getByTestId('rates-wait-note');
  await refreshUntil(page, async () => (await wait.count()) === 0);
  await expect(page.getByTestId('rates-card-indexing').locator('.value')).toContainText('/s');
  await expect(page.getByRole('status').filter({ hasText: /^Averaged over about \d+ s\.$/ })).toBeVisible();

  const rows = page.getByTestId('rates-node-row');
  await expect(rows).toHaveCount(12);
  // the busiest node is first-class: a bar with a width and a share of the indexing
  const bars = rows.locator('.bar .fill');
  const widths = await bars.evaluateAll((els) => els.map((e) => (e as HTMLElement).style.width));
  expect(widths.length).toBe(12);
  expect(widths.some((w) => w === '100%')).toBe(true);
  await expect(rows.first().locator('td').nth(2)).toContainText('%');
  const link = rows.first().getByRole('link');
  const name = (await link.innerText()).trim();
  await link.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/node/`));
  await expect(page.getByTestId('rate-chips-node')).toBeVisible();
  await expect(page.getByTestId('rate-chips-node')).toContainText('Indexing');
  expect(name.length).toBeGreaterThan(0);
});

test('rates: busiest indices toggle between indexing and search, filter by name, and show data streams', async ({ page }) => {
  await login(page);
  await openRates(page);
  const table = page.getByTestId('busiest-table');
  await refreshUntil(page, async () => (await table.count()) > 0);
  const rows = page.getByTestId('busiest-row');
  await expect(rows.first()).toBeVisible();
  await expect(page.getByTestId('busiest-scope-indices')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('busiest-sort-indexing')).toHaveAttribute('aria-pressed', 'true');
  await expect(table.getByRole('columnheader', { name: 'Indexing' })).toHaveAttribute('aria-sort', 'descending');

  // search
  await page.getByTestId('busiest-sort-search').click();
  await expect(page.getByTestId('busiest-sort-search')).toHaveAttribute('aria-pressed', 'true');
  await expect(table.getByRole('columnheader', { name: 'Search' })).toHaveAttribute('aria-sort', 'descending');
  await expect(table.getByRole('columnheader', { name: 'Indexing' })).not.toHaveAttribute('aria-sort', 'descending');
  await expect(rows.first()).toBeVisible();
  await page.getByTestId('busiest-sort-indexing').click();
  await expect(table.getByRole('columnheader', { name: 'Indexing' })).toHaveAttribute('aria-sort', 'descending');

  // the name filter keeps only matching names, a name nobody has says so
  await page.getByTestId('busiest-name').fill('metrics');
  await expect.poll(async () => (await rows.locator('td.mono a').allInnerTexts()).every((n) => n.includes('metrics'))).toBe(true);
  await expect(rows.first()).toBeVisible();
  await page.getByTestId('busiest-name').fill('zz-no-index-has-this-name');
  await expect(page.getByTestId('busiest-empty')).toContainText('No index matches the name filter.');
  await page.getByTestId('busiest-name').fill('');

  // data streams
  await page.getByTestId('busiest-scope-datastreams').click();
  await expect(page.getByTestId('busiest-scope-datastreams')).toHaveAttribute('aria-pressed', 'true');
  await expect(table.getByRole('columnheader', { name: 'Backing indices' })).toBeVisible();
  await expect(rows.first().locator('td.mono a')).toHaveAttribute('href', new RegExp(`#/c/${CLUSTER}/datastreams/`));
  await page.getByTestId('busiest-scope-indices').click();
  await expect(table.getByRole('columnheader', { name: 'Backing indices' })).toHaveCount(0);
});

test('hot spots: hot nodes, hot shards with candidate counts, the skew check from a row, and placement', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/ops/hotspots`);
  await expect(page.getByTestId('hotspots-panel')).toBeVisible();
  const nodeRows = page.getByTestId('hotnodes-row');
  await expect(nodeRows.first()).toBeVisible();
  const shardsWait = page.getByTestId('hotshards-wait');
  await refreshUntil(page, async () => (await shardsWait.count()) === 0 && (await page.getByTestId('hotnodes-wait').count()) === 0);

  await expect(page.getByRole('heading', { name: 'Hot nodes' })).toBeVisible();
  expect(await nodeRows.count()).toBeGreaterThan(2);
  await expect(page.getByRole('status').filter({ hasText: /^Averaged over about \d+ s\.$/ })).toBeVisible();

  // hot shards: the coverage sentence names the candidate count, the sources list says what was sampled
  await expect(page.getByTestId('hotshards-coverage')).toContainText(/Per-shard rates exist only for the [\d,]+ sampled candidate (index|indices)/);
  await expect(page.getByRole('list', { name: 'Candidate sources' }).locator('li').first()).toContainText('sampled of');
  const shardRows = page.getByTestId('hotshards-row');
  await refreshUntil(page, async () => (await shardRows.count()) > 0); // per-shard rates need a sample of their own
  const kinds = async () => [...new Set((await shardRows.locator('td:nth-child(3)').allInnerTexts()).map((k) => k.trim()))];
  await page.getByTestId('hotshards-copy-true').click();
  await expect(page.getByTestId('hotshards-copy-true')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(kinds).toEqual(['Primary']);
  await page.getByTestId('hotshards-copy-false').click();
  await expect.poll(kinds).toEqual(['Replica']);
  await page.getByTestId('hotshards-copy-any').click();
  await expect(page.getByTestId('hotshards-limit')).toHaveValue('25');
  await expect.poll(async () => await shardRows.count()).toBe(25);
  await page.getByTestId('hotshards-limit').selectOption('50');
  await expect.poll(async () => await shardRows.count()).toBe(50);

  // the skew input is empty until a row is used; "Check skew" in a row fills it in and shows the table
  await expect(page.getByTestId('skew-input')).toHaveValue('');
  await expect(page.getByText('Type an exact index name, or choose Check skew')).toBeVisible();
  const index = (await shardRows.first().locator('td.mono a').innerText()).trim();
  await shardRows.first().getByRole('button', { name: /^Check skew/ }).click();
  await expect(page.getByTestId('skew-input')).toHaveValue(index);
  await expect(page.getByTestId('skew-summary')).toContainText(index);
  await expect(page.getByTestId('skew-table')).toBeVisible();
  await expect(page.getByTestId('skew-row').first()).toBeVisible();
  await expect(page.getByTestId('skew-summary')).toContainText('primary shard');

  // a typed name is validated, an unknown one is "not found"
  await page.getByTestId('skew-input').fill('logs-*');
  await page.getByTestId('skew-check').click();
  await expect(page.getByRole('alert').filter({ hasText: 'Use one exact index name' })).toBeVisible();
  await page.getByTestId('skew-input').fill('zz-no-such-index');
  await page.getByTestId('skew-check').click();
  await expect(page.getByTestId('skew-notfound')).toBeVisible();

  // placement: one table per tier, the findings list or the quiet sentence
  await expect(page.getByRole('heading', { name: 'Placement' })).toBeVisible();
  await expect(page.getByTestId('placement-table').first()).toBeVisible();
  await expect(page.getByTestId('placement-table').first().locator('tbody tr').first()).toBeVisible();
  await expect(page.getByTestId('placement-findings').or(page.getByText('Nothing unusual in the current sample.'))).toBeVisible();
});

test('the overview, the node list, and the index detail show the rate chips and columns', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const chips = page.getByTestId('rate-chips-cluster');
  await expect(chips).toBeVisible();
  await expect(chips).toContainText('Indexing');
  await expect(chips).toContainText('Search');
  await expect.poll(async () => /\d.*\/s|0\/s/.test(await chips.innerText()), { timeout: 60_000 }).toBe(true);

  await goToTab(page, 'Nodes');
  await expect(page.getByTestId('nodes-rates-note')).toContainText('appear after the second refresh');
  await expect(page.getByTestId('node-indexing').first()).toBeVisible();
  await expect(page.getByTestId('node-search').first()).toBeVisible();
  await expect.poll(async () => /\/s$/.test((await page.getByTestId('node-search').first().innerText()).trim()) || /^\d/.test((await page.getByTestId('node-search').first().innerText()).trim()), { timeout: 60_000 }).toBe(true);


  // the index detail has its own chips
  await page.goto(`./#/c/${CLUSTER}/ops/rates`);
  const first = page.getByTestId('busiest-row').first().locator('td.mono a');
  await refreshUntil(page, async () => (await page.getByTestId('busiest-row').count()) > 0);
  await first.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/`));
  await expect(page.getByTestId('rate-chips-index')).toContainText('Indexing');
  await expect(page.getByTestId('rate-chips-index')).toContainText('Search');
});
