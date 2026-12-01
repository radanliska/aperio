import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Data Streams screen on the mock, whose backing indices (`.ds-<stream>-<date>-<generation>`)
 * make up the streams. The data is generated, so the checks do not depend on particular names:
 * the list and its count, search and sort on the server, the two switches (hidden and system
 * streams, last write), the detail with its backing indices and the write index, the links to
 * the index detail and back, and the group menu that still opens on Indices. Elements are found
 * by role and data-testid. The tests share one mock and run in order (one worker).
 */

const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });
const count = (page: Page) => page.getByTestId('ds-count');
const total = async (page: Page): Promise<number> => {
  await expect(count(page)).toHaveText(/\d/);
  const text = (await count(page).innerText()).replace(/,/g, '');
  const m = /(\d+)(?: of \d+)? data streams?/.exec(text);
  if (!m) throw new Error(`cannot parse "${text}"`);
  return Number(m[1]);
};

async function open(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  await expect(page.getByTestId('ds-view-root')).toBeVisible();
  await expect(rows(page).first()).toBeVisible();
}

test('the list shows the streams with their columns', async ({ page }) => {
  await open(page);
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/datastreams$`));
  for (const name of ['Name', 'Status', 'Generation', 'Backing indices', 'Size', 'Docs', 'Template', 'Retention']) {
    await expect(page.getByRole('columnheader', { name: new RegExp(`^${name}$`) })).toBeVisible();
  }
  // Last write is off by default: no column.
  await expect(page.getByRole('columnheader', { name: /^Last write$/ })).toHaveCount(0);
  expect(await total(page)).toBeGreaterThan(0);
  await expect(page.getByTestId('ds-open').first()).toBeVisible();
  // The exact size is a tooltip of the Size cell.
  await expect(rows(page).first().locator('[title$=" bytes"]')).toHaveCount(1);
});

test('search and sort run on the server', async ({ page }) => {
  await open(page);
  const all = await total(page);
  await page.getByTestId('ds-search').fill('logs-*');
  await expect.poll(async () => total(page)).toBeLessThan(all);
  await expect(rows(page).first()).toContainText('logs-');
  await page.getByTestId('ds-search').fill('zzzz-no-such');
  await expect(page.getByText('No data stream matches the filter.')).toBeVisible();
  await page.getByTestId('ds-search').fill('');
  await expect.poll(async () => total(page)).toBe(all);
  const size = page.getByRole('columnheader', { name: /^Size$/ });
  await size.getByRole('button').click();
  await size.getByRole('button').click();
  await expect(size).toHaveAttribute('aria-sort', 'descending');
});

test('the switches: hidden streams add rows, last write adds a column', async ({ page }) => {
  await open(page);
  const visible = await total(page);
  await page.getByTestId('ds-hidden').check();
  await expect.poll(async () => total(page)).toBeGreaterThan(visible);
  await page.getByTestId('ds-hidden').uncheck();
  await expect.poll(async () => total(page)).toBe(visible);
  await page.getByTestId('ds-last-write').check();
  await expect(page.getByRole('columnheader', { name: /^Last write$/ })).toBeVisible();
  await expect(page.getByRole('row').getByText(/ago|just now/).first()).toBeVisible();
  await page.getByTestId('ds-last-write').uncheck();
  await expect(page.getByRole('columnheader', { name: /^Last write$/ })).toHaveCount(0);
});

test('the detail lists the backing indices and links to the index', async ({ page }) => {
  await open(page);
  const link = page.getByTestId('ds-open').first();
  const name = (await link.innerText()).trim();
  await link.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/datastreams/`));
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
  await expect(page.getByTestId('ds-fact-generation')).toBeVisible();
  await expect(page.getByTestId('ds-fact-timestamp')).toHaveText('@timestamp');
  const backing = page.getByTestId('ds-backing').locator('tbody tr');
  expect(await backing.count()).toBeGreaterThan(0);
  // Oldest first: the write index is the last row.
  await expect(page.getByTestId('ds-write-index')).toHaveCount(1);
  await expect(backing.last().getByTestId('ds-write-index')).toBeVisible();
  const index = backing.first().getByTestId('ds-index-link');
  const indexName = (await index.innerText()).trim();
  await index.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/`));
  // The index detail links back to the stream.
  await expect(page.getByTestId('index-data-stream')).toHaveText(/^Data stream: /);
  expect(indexName.startsWith('.ds-')).toBe(true);
  await page.getByTestId('index-data-stream').click();
  await expect(page.getByTestId('ds-detail')).toBeVisible();
  await page.getByTestId('ds-back').click();
  await expect(rows(page).first()).toBeVisible();
});

test('the backing indices sort by a clicked header', async ({ page }) => {
  await open(page);
  await page.getByTestId('ds-open').first().click();
  await expect(page.getByTestId('ds-detail')).toBeVisible();
  const backing = page.getByTestId('ds-backing');
  const names = () => backing.getByTestId('ds-index-link').allInnerTexts();
  const original = await names();
  const nameHeader = backing.getByRole('columnheader', { name: /^Index/ });
  await expect(nameHeader).toHaveAttribute('aria-sort', 'none');
  await nameHeader.getByRole('button').click();
  await expect(nameHeader).toHaveAttribute('aria-sort', 'ascending');
  const asc = await names();
  expect(asc).toEqual([...original].sort((a, b) => a.localeCompare(b, 'en')));
  await nameHeader.getByRole('button').click();
  await expect(nameHeader).toHaveAttribute('aria-sort', 'descending');
  expect(await names()).toEqual([...asc].reverse());
  // Sorting only reorders; the write index keeps its marker.
  await expect(page.getByTestId('ds-write-index')).toHaveCount(1);
  // A number column starts with the largest value: the newest generation first.
  const genHeader = backing.getByRole('columnheader', { name: /^Gen\./ });
  await genHeader.getByRole('button').click();
  await expect(genHeader).toHaveAttribute('aria-sort', 'descending');
  await expect(nameHeader).toHaveAttribute('aria-sort', 'none');
  expect(await names()).toEqual([...original].reverse());
  await genHeader.getByRole('button').click();
  await expect(genHeader).toHaveAttribute('aria-sort', 'ascending');
  expect(await names()).toEqual(original);
});

test('the Data menu opens on Indices', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const g = page.getByTestId('nav-group-data');
  await g.focus();
  await page.keyboard.press('ArrowDown');
  const items = page.getByRole('menu').getByRole('menuitem');
  await expect(items).toHaveText([/Aliases/, /Create index/, /Data Streams/, /ILM/, /Indices/, /Snapshots/, /Templates/]);
  await expect(items.nth(4)).toBeFocused();
});

test('the rate columns and the detail chips come from the shared counters and sort on the server', async ({ page }) => {
  await open(page);
  const endpoint = `api/c/${CLUSTER}/data-streams`;
  // The rate columns appear once the server could read the counters; a dash stands for "not known yet".
  for (const name of ['Indexing\\/s', 'Search\\/s']) {
    await expect(page.getByRole('columnheader', { name: new RegExp(`^${name}$`) })).toBeVisible();
  }
  // Refresh until a second sample exists and a rate is shown.
  const cell = page.getByTestId('ds-indexing').first();
  await expect
    .poll(
      async () => {
        const text = (await cell.innerText()).trim();
        if (text !== '—') return true;
        await page.getByRole('button', { name: 'Refresh', exact: true }).click();
        await page.waitForTimeout(1500);
        return false;
      },
      { timeout: 60_000, intervals: [200] },
    )
    .toBe(true);
  // The order is made by the server: rates in the asked direction, streams without a rate last.
  for (const sort of ['indexing', 'search'] as const) {
    for (const dir of ['desc', 'asc']) {
      const res = await page.request.get(`${endpoint}?rates=true&sort=${sort}&dir=${dir}&limit=100`);
      expect(res.ok()).toBe(true);
      const body = await res.json();
      expect(body.rates_loaded).toBe(true);
      const values = (body.rows as Array<{ indexing_per_s: number | null; search_per_s: number | null }>).map((r) => (sort === 'indexing' ? r.indexing_per_s : r.search_per_s));
      const known = values.filter((v): v is number => v !== null);
      expect(values.slice(0, known.length).every((v) => v !== null), `${sort} ${dir}: unknown rates are last`).toBe(true);
      expect(known).toEqual([...known].sort((a, b) => (dir === 'desc' ? b - a : a - b)));
    }
  }
  // A click on a header sorts, with aria-sort; the keyboard works too.
  const head = page.getByRole('columnheader', { name: /^Search\/s$/ });
  await head.getByRole('button').click();
  await expect(head).toHaveAttribute('aria-sort', 'descending');
  await head.getByRole('button').click();
  await expect(head).toHaveAttribute('aria-sort', 'ascending');
  // Without `rates=true` the answer carries no rate and says so (the columns are then hidden).
  const plain = await (await page.request.get(`${endpoint}?limit=5`)).json();
  expect(plain.rates_loaded).toBe(false);
  expect(plain.rows.every((r: { indexing_per_s: number | null }) => r.indexing_per_s === null)).toBe(true);
  // The detail header has the chips of the stream, like the index detail.
  await page.getByTestId('ds-open').first().click();
  await expect(page.getByTestId('ds-detail')).toBeVisible();
  const chips = page.getByTestId('rate-chips-datastream');
  await expect(chips).toBeVisible();
  await expect(chips).toContainText('Indexing');
  await expect(chips).toContainText('Search');
});
