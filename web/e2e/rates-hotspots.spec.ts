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
  await expect(rows.first().locator('td').nth(3)).toContainText('%');
  const link = rows.first().getByRole('link');
  const name = (await link.innerText()).trim();
  await link.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/node/`));
  await expect(page.getByTestId('rate-chips-node')).toBeVisible();
  await expect(page.getByTestId('rate-chips-node')).toContainText('Indexing');
  expect(name.length).toBeGreaterThan(0);
});

test('rates: busiest indices sort by every column, filter by name, and show data streams', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/ops/rates/indices`);
  await expect(page.getByTestId('rates-section-indices')).toBeVisible();
  const table = page.getByTestId('busiest-table');
  await refreshUntil(page, async () => (await table.count()) > 0);
  const rows = page.getByTestId('busiest-row');
  await expect(rows.first()).toBeVisible();
  await expect(page.getByTestId('busiest-scope-indices')).toHaveAttribute('aria-pressed', 'true');
  const head = (name: string) => table.getByRole('columnheader', { name, exact: true });
  await expect(head('Indexing')).toHaveAttribute('aria-sort', 'descending');

  // every column header sorts: a click, the keyboard, and the direction flip
  await head('Search').getByRole('button').click();
  await expect(head('Search')).toHaveAttribute('aria-sort', 'descending');
  await expect(head('Indexing')).toHaveAttribute('aria-sort', 'none');
  await expect(rows.first()).toBeVisible();
  await head('Name').getByRole('button').click();
  await expect(head('Name')).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(async () => {
    const names = await rows.locator('td.mono a').allInnerTexts();
    return JSON.stringify(names) === JSON.stringify([...names].sort());
  }).toBe(true);
  await head('Name').getByRole('button').focus();
  await page.keyboard.press('Enter');
  await expect(head('Name')).toHaveAttribute('aria-sort', 'descending');
  for (const col of ['Documents', 'Size', 'Indexing']) {
    await head(col).getByRole('button').click();
    await expect(head(col)).toHaveAttribute('aria-sort', 'descending');
    await expect(rows.first()).toBeVisible();
  }
  await head('Size').getByRole('button').click();
  await expect(head('Size')).toHaveAttribute('aria-sort', 'descending');
  await head('Size').getByRole('button').click();
  await expect(head('Size')).toHaveAttribute('aria-sort', 'ascending');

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
  await expect(head('Backing indices')).toBeVisible();
  await head('Backing indices').getByRole('button').click();
  await expect(head('Backing indices')).toHaveAttribute('aria-sort', 'descending');
  await expect(rows.first().locator('td.mono a')).toHaveAttribute('href', new RegExp(`#/c/${CLUSTER}/datastreams/`));
  await page.getByTestId('busiest-scope-indices').click();
  await expect(head('Backing indices')).toHaveCount(0);
  // the sort that only data streams have falls back to indexing
  await expect(head('Indexing')).toHaveAttribute('aria-sort', 'descending');
});

test('rates: the node table sorts by every column and filters by name like the Nodes screen', async ({ page }) => {
  await login(page);
  await openRates(page);
  const table = page.getByTestId('rates-nodes');
  const rows = page.getByTestId('rates-node-row');
  await expect(rows).toHaveCount(12);
  const head = (name: string) => table.getByRole('columnheader', { name, exact: true });
  await expect(head('Indexing')).toHaveAttribute('aria-sort', 'descending');
  const names = async () => (await rows.locator('td:first-child a').allInnerTexts()).map((n) => n.trim());
  await head('Node').getByRole('button').click();
  await expect(head('Node')).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(async () => JSON.stringify(await names())).toBe(JSON.stringify([...(await names())].sort()));
  await head('Node').getByRole('button').click();
  await expect(head('Node')).toHaveAttribute('aria-sort', 'descending');
  await expect.poll(async () => (await names())[0]! >= (await names())[11]!).toBe(true);
  for (const col of ['Indexing', 'Search', 'Share of indexing', 'Compared to average']) {
    await head(col).getByRole('button').click();
    await expect(head(col)).toHaveAttribute('aria-sort', 'descending');
    await expect(rows).toHaveCount(12);
  }
  // the filter: substring (case-insensitive) and glob, with the same placeholder as the Nodes screen
  const filter = page.getByTestId('rates-node-filter');
  await expect(filter).toHaveAttribute('placeholder', 'Filter by name, or any column (text, or a pattern with *)');
  const first = (await names())[0]!;
  await filter.fill(first.slice(1, 4).toUpperCase());
  await expect.poll(async () => (await names()).every((n) => n.toLowerCase().includes(first.slice(1, 4).toLowerCase()))).toBe(true);
  await filter.fill(`${first}*`);
  await expect(rows).toHaveCount(1);
  await expect(page.getByTestId('rates-node-count')).toContainText('1 of 12 nodes');
  await filter.fill('zz-no-node');
  await expect(page.getByTestId('rates-nodes-empty')).toContainText('No node matches the name filter.');
  // the totals above do not depend on the filter
  await expect(page.getByTestId('rates-card-indexing')).toBeVisible();
  await filter.fill('');
  await expect(rows).toHaveCount(12);
});

test('rates: Nodes and Indices sections have their own URLs, the last one is remembered, and a hidden one asks for nothing', async ({ page }) => {
  await login(page);
  const requested: string[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (u.pathname.includes('/rates/indices') || u.pathname.includes('/rates/datastreams')) requested.push(u.pathname);
  });
  await openRates(page);
  const nav = page.getByRole('navigation', { name: 'Rates sections' });
  await expect(nav.getByRole('link', { name: 'Nodes' })).toHaveAttribute('aria-current', 'page');
  await expect(page.getByTestId('rates-section-nodes')).toBeVisible();
  await expect(page.getByTestId('rates-card-indexing')).toBeVisible();
  // the cluster totals stay above both sections, and the Indices list was never asked for
  await refreshBtn(page).click();
  await page.waitForTimeout(500);
  expect(requested).toEqual([]);

  await nav.getByRole('link', { name: 'Indices' }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/rates/indices$`));
  await expect(nav.getByRole('link', { name: 'Indices' })).toHaveAttribute('aria-current', 'page');
  await expect(page.getByTestId('rates-section-indices')).toBeVisible();
  await expect(page.getByTestId('rates-card-indexing')).toBeVisible();
  await expect.poll(() => requested.length).toBeGreaterThan(0);

  // keyboard: the links are reachable and Enter follows one
  await nav.getByRole('link', { name: 'Nodes' }).focus();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/rates/nodes$`));
  await expect(page.getByTestId('rates-section-nodes')).toBeVisible();
  const before = requested.length;
  await refreshBtn(page).click();
  await page.waitForTimeout(500);
  expect(requested.length).toBe(before);

  // remembered: the Rates link without a section opens the last one used
  await nav.getByRole('link', { name: 'Indices' }).click();
  await page.goto(`./#/c/${CLUSTER}/ops/hotspots`);
  await expect(page.getByTestId('hotspots-panel')).toBeVisible();
  await page.getByTestId('sub-rates').click();
  await expect(page.getByTestId('rates-section-indices')).toBeVisible();
  await expect(nav.getByRole('link', { name: 'Indices' })).toHaveAttribute('aria-current', 'page');
  // a deep link wins over the remembered one
  await page.goto(`./#/c/${CLUSTER}/ops/rates/nodes`);
  await expect(page.getByTestId('rates-section-nodes')).toBeVisible();
});

test('rates: both sections fit a 320 px window without a horizontal page scroll', async ({ page }) => {
  await login(page);
  await page.setViewportSize({ width: 320, height: 700 });
  for (const sub of ['nodes', 'indices']) {
    await page.goto(`./#/c/${CLUSTER}/ops/rates/${sub}`);
    await expect(page.getByTestId(`rates-section-${sub}`)).toBeVisible();
    await expect(page.getByRole('navigation', { name: 'Rates sections' })).toBeVisible();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);
  }
});

test('hot spots: hot nodes, hot shards with candidate counts, the skew check from a row, and placement, one section at a time', async ({ page }) => {
  await login(page);
  const requested: string[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    const m = /\/hotspots\/(\w+)/.exec(u.pathname);
    if (m) requested.push(m[1]!);
  });
  await page.goto(`./#/c/${CLUSTER}/ops/hotspots/nodes`);
  await expect(page.getByTestId('hotspots-panel')).toBeVisible();
  const sections = page.getByRole('navigation', { name: 'Hot spots sections' });
  await expect(sections.getByRole('link')).toHaveText(['Nodes', 'Shards', 'Skew', 'Placement']);
  await expect(sections.getByRole('link', { name: 'Nodes' })).toHaveAttribute('aria-current', 'page');
  const nodeRows = page.getByTestId('hotnodes-row');
  await expect(nodeRows.first()).toBeVisible();
  await refreshUntil(page, async () => (await page.getByTestId('hotnodes-wait').count()) === 0);

  await expect(page.getByRole('heading', { name: 'Hot nodes' })).toBeVisible();
  expect(await nodeRows.count()).toBeGreaterThan(2);
  await expect(page.getByRole('status').filter({ hasText: /^Averaged over about \d+ s\.$/ })).toBeVisible();
  // while Nodes is open nothing else is asked for
  expect(requested.filter((r) => r !== 'nodes')).toEqual([]);

  // every column of the hot node tables sorts in the browser
  const nodeHead = (name: string) => page.getByTestId('hotnodes-table').first().getByRole('columnheader', { name, exact: true });
  await expect(nodeHead('Indexing')).toHaveAttribute('aria-sort', 'descending');
  await nodeHead('Node').getByRole('button').click();
  await expect(nodeHead('Node')).toHaveAttribute('aria-sort', 'ascending');
  await nodeHead('Node').getByRole('button').click();
  await expect(nodeHead('Node')).toHaveAttribute('aria-sort', 'descending');

  // hot shards: the coverage sentence names the candidate count, the sources list says what was sampled
  await sections.getByRole('link', { name: 'Shards' }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/hotspots/shards$`));
  await expect(page.getByTestId('hotspots-section-shards')).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Hot nodes' })).toHaveCount(0);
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
  // every data column sorts; the action column is marked as not sortable, with the reason
  const shardHead = (name: string) => page.getByTestId('hotshards-table').getByRole('columnheader', { name, exact: true });
  await shardHead('Index').getByRole('button').click();
  await expect(shardHead('Index')).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(async () => {
    const names = await shardRows.locator('td.mono a').allInnerTexts();
    return JSON.stringify(names) === JSON.stringify([...names].sort((a, b) => a.localeCompare(b, 'en', { sensitivity: 'base', numeric: true })));
  }).toBe(true);
  await shardHead('Documents').getByRole('button').click();
  await expect(shardHead('Documents')).toHaveAttribute('aria-sort', 'descending');
  await expect(shardHead('Skew')).toHaveAttribute('data-sort-exempt', /.+/);

  // "Check skew" in a row opens the Skew section with the index filled in
  const index = (await shardRows.first().locator('td.mono a').innerText()).trim();
  await shardRows.first().getByRole('button', { name: /^Check skew/ }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/hotspots/skew$`));
  await expect(page.getByTestId('skew-input')).toHaveValue(index);
  await expect(page.getByTestId('skew-summary')).toContainText(index);
  await expect(page.getByTestId('skew-table')).toBeVisible();
  await expect(page.getByTestId('skew-row').first()).toBeVisible();
  await expect(page.getByTestId('skew-summary')).toContainText('primary shard');
  const skewHead = (name: string) => page.getByTestId('skew-table').getByRole('columnheader', { name, exact: true });
  await skewHead('Size').getByRole('button').click();
  await expect(skewHead('Size')).toHaveAttribute('aria-sort', 'descending');

  // a typed name is validated, an unknown one is "not found"
  await page.getByTestId('skew-input').fill('logs-*');
  await page.getByTestId('skew-check').click();
  await expect(page.getByRole('alert').filter({ hasText: 'Use one exact index name' })).toBeVisible();
  await page.getByTestId('skew-input').fill('zz-no-such-index');
  await page.getByTestId('skew-check').click();
  await expect(page.getByTestId('skew-notfound')).toBeVisible();

  // placement: one table per tier, the findings list or the quiet sentence
  await sections.getByRole('link', { name: 'Placement' }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/hotspots/placement$`));
  await expect(page.getByRole('heading', { name: 'Placement' })).toBeVisible();
  await expect(page.getByTestId('placement-table').first()).toBeVisible();
  await expect(page.getByTestId('placement-table').first().locator('tbody tr').first()).toBeVisible();
  await expect(page.getByTestId('placement-findings').or(page.getByText('Nothing unusual in the current sample.'))).toBeVisible();
  const placeHead = page.getByTestId('placement-table').first().getByRole('columnheader', { name: 'Primaries', exact: true });
  await placeHead.getByRole('button').click();
  await expect(placeHead).toHaveAttribute('aria-sort', 'descending');

  // the last section used is remembered when the Hot spots link has no section, a deep link wins
  await page.goto(`./#/c/${CLUSTER}/ops/rates`);
  await page.getByTestId('sub-hotspots').click();
  await expect(sections.getByRole('link', { name: 'Placement' })).toHaveAttribute('aria-current', 'page');
  await page.goto(`./#/c/${CLUSTER}/ops/hotspots/nodes`);
  await expect(sections.getByRole('link', { name: 'Nodes' })).toHaveAttribute('aria-current', 'page');
  // each section asked for its own data only while it was open: skew only after an index was chosen
  expect(requested).toContain('shards');
  expect(requested).toContain('placement');
});

test('hot spots: the sections fit a 320 px window', async ({ page }) => {
  await login(page);
  await page.setViewportSize({ width: 320, height: 700 });
  for (const sub of ['nodes', 'shards', 'skew', 'placement']) {
    await page.goto(`./#/c/${CLUSTER}/ops/hotspots/${sub}`);
    await expect(page.getByTestId(`hotspots-section-${sub}`)).toBeVisible();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);
  }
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
  await page.goto(`./#/c/${CLUSTER}/ops/rates/indices`);
  const first = page.getByTestId('busiest-row').first().locator('td.mono a');
  await refreshUntil(page, async () => (await page.getByTestId('busiest-row').count()) > 0);
  await first.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/`));
  await expect(page.getByTestId('rate-chips-index')).toContainText('Indexing');
  await expect(page.getByTestId('rate-chips-index')).toContainText('Search');
});
