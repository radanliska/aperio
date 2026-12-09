import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, counts, goToTab, login } from './helpers';

/**
 * The filter field searches every column of a table, not only the name. Read only. Runs against a
 * mock started with `--mixed-nodes` (nodes on three address ranges, three versions): the Nodes
 * table is filtered by a version and by an address pattern, the Indices table by a UUID, and the
 * data streams by a template name. Every figure on screen is checked against the API.
 */
interface Win<T> {
  matched: number;
  total: number;
  rows: T[];
}
const q = encodeURIComponent;
async function win<T>(page: Page, path: string, params: string): Promise<Win<T>> {
  const r = await page.request.get(`./api/c/${CLUSTER}/${path}?${params}`);
  expect(r.ok()).toBe(true);
  return (await r.json()) as Win<T>;
}

const filter = (page: Page) => page.getByPlaceholder(/Filter by name/);
const rows = (page: Page) => page.locator('.body [role="row"]');
const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });

async function openNodes(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Nodes');
  await expect(page.getByTestId('nodes-units')).toBeVisible();
  await expect(rows(page).first()).toBeVisible();
}

test('Nodes: a version, an address, a glob and two words find the nodes, the hint lists the columns', async ({ page }) => {
  await openNodes(page);
  const all = await counts(page);
  expect(all.total).toBeGreaterThan(100);

  // The placeholder says more than the name, and the hint names the real columns.
  await expect(filter(page)).toHaveAttribute('placeholder', /any column/);
  await page.getByRole('button', { name: 'About the filter' }).click();
  await expect(page.getByRole('tooltip')).toContainText('IP, zone and other attributes, roles');
  await expect(page.getByRole('tooltip')).toContainText('version');
  await page.keyboard.press('Escape');

  // A version (not part of the name).
  const old = await win<{ name: string; version: string }>(page, 'nodes', `limit=500&q=${q('8.14.2')}`);
  expect(old.matched).toBeGreaterThan(5);
  expect(old.matched).toBeLessThan(all.total);
  expect(old.rows.every((n) => n.version === '8.14.2')).toBe(true);
  await filter(page).fill('8.14.2');
  await expect.poll(async () => (await counts(page)).matched).toBe(old.matched);
  await expect(rows(page).first()).toContainText('8.14.2');
  await shot(page, 'filter-all-columns-nodes-version');

  // An address pattern matches one whole value.
  const net = await win<{ ip: string }>(page, 'nodes', `limit=500&q=${q('172.16.*')}`);
  expect(net.matched).toBeGreaterThan(20);
  expect(net.rows.every((n) => n.ip.startsWith('172.16.'))).toBe(true);
  await filter(page).fill('172.16.*');
  await expect.poll(async () => (await counts(page)).matched).toBe(net.matched);
  await expect(rows(page).first()).toContainText('172.16.');

  // Two words must both match, in any order.
  const both = await win<{ name: string; ip: string; version: string }>(page, 'nodes', `limit=500&q=${q('8.14.2 172.16.')}`);
  expect(both.matched).toBeLessThan(Math.min(old.matched, net.matched) + 1);
  expect(both.rows.every((n) => n.version === '8.14.2' && n.ip.startsWith('172.16.'))).toBe(true);
  await filter(page).fill('172.16. 8.14.2');
  await expect.poll(async () => (await counts(page)).matched).toBe(both.matched);

  // Nothing matches.
  await filter(page).fill('no-such-value-anywhere');
  await expect(page.getByText(/0 nodes|No node/i).first()).toBeVisible();
  await filter(page).fill('');
  await expect.poll(async () => (await counts(page)).matched).toBe(all.total);
});

test('Indices: a UUID and a data stream name find the index, and a name with its health word', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Indices');
  await expect(rows(page).first()).toBeVisible();
  const first = await win<{ name: string; uuid: string; health: string }>(page, 'indices', 'sort=name&limit=3');
  const target = first.rows[1]!;
  await expect(filter(page)).toHaveAttribute('placeholder', /any column/);

  // The UUID is not shown in a column, yet it is searched.
  const byUuid = await win<{ name: string }>(page, 'indices', `limit=10&q=${q(target.uuid)}`);
  expect(byUuid.matched).toBe(1);
  expect(byUuid.rows[0]!.name).toBe(target.name);
  await filter(page).fill(target.uuid);
  await expect.poll(async () => (await counts(page)).matched).toBe(1);
  await expect(rows(page).first()).toContainText(target.name);

  // A data stream name finds its backing indices (their names are `.ds-<stream>-<date>-<generation>`).
  const streams = await win<{ name: string }>(page, 'data-streams', 'limit=1');
  expect(streams.matched).toBeGreaterThan(0);
  const stream = streams.rows[0]!.name;
  const byStream = await win<{ name: string }>(page, 'indices', `limit=10&q=${q(stream)}`);
  expect(byStream.matched).toBeGreaterThan(0);
  await filter(page).fill(stream);
  await expect.poll(async () => (await counts(page)).matched).toBe(byStream.matched);

  // A word that is the health of the index, together with its name: both columns count.
  await filter(page).fill(`${target.name} ${target.health}`);
  await expect.poll(async () => (await counts(page)).matched).toBeGreaterThanOrEqual(1);
  await filter(page).fill('');
  await shot(page, 'filter-all-columns-indices');
});

test('Data streams: a template name finds the streams that use it', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  await expect(page.getByTestId('ds-view-root')).toBeVisible();
  const list = await win<{ name: string; template: string | null }>(page, 'data-streams', 'limit=500');
  const withTemplate = list.rows.find((s) => s.template);
  expect(withTemplate).toBeTruthy();
  const template = withTemplate!.template!;
  const expected = list.rows.filter((s) => `${s.template ?? ''}`.toLowerCase().includes(template.toLowerCase())).length;
  const byTemplate = await win<{ name: string }>(page, 'data-streams', `limit=500&q=${q(template)}`);
  expect(byTemplate.matched).toBeGreaterThanOrEqual(expected);
  await expect(page.getByPlaceholder(/Filter by name/)).toHaveAttribute('placeholder', /any column/);
  await page.getByTestId('ds-search').fill(template);
  await expect(page.getByTestId('ds-count')).toContainText(`${byTemplate.matched}`);
});
