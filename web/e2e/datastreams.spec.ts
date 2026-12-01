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
  await page.getByTestId('ds-sort-name').click();
  await expect(nameHeader).toHaveAttribute('aria-sort', 'ascending');
  const asc = await names();
  expect(asc).toEqual([...original].sort((a, b) => a.localeCompare(b, 'en')));
  await page.getByTestId('ds-sort-name').click();
  await expect(nameHeader).toHaveAttribute('aria-sort', 'descending');
  expect(await names()).toEqual([...asc].reverse());
  // Sorting only reorders; the write index keeps its marker.
  await expect(page.getByTestId('ds-write-index')).toHaveCount(1);
  await page.getByTestId('ds-sort-generation').click();
  await expect(backing.getByRole('columnheader', { name: /^Gen\./ })).toHaveAttribute('aria-sort', 'ascending');
  await expect(nameHeader).toHaveAttribute('aria-sort', 'none');
  expect(await names()).toEqual(original);
});

test('the Data menu opens on Indices', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const g = page.getByTestId('nav-group-data');
  await g.focus();
  await page.keyboard.press('ArrowDown');
  const items = page.getByRole('menu').getByRole('menuitem');
  await expect(items).toHaveText([/Indices/, /Data Streams/, /Aliases/, /Templates/, /ILM/, /Snapshots/, /Create index/]);
  await expect(items.nth(0)).toBeFocused();
});
