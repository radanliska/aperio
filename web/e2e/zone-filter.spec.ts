import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';
import { gridState, openGrid, waitGridComplete } from './gridhelpers';
import { matrixState, openMatrix } from './overviewhelpers';

/**
 * The zone filter (the `zone` node attribute) of the Overview: the shard matrix and the density map
 * narrow their node rows and columns to the chosen zones, like the node-type buttons do. Against the
 * 50k index / 200 node mock, whose nodes sit in three zones in turn (dc1, dc2, dc3). Read only.
 */
test.describe.configure({ mode: 'serial' });

const zoneBtn = (page: Page, z: string) => page.getByTestId('zone-filter').locator(`button[data-zone="${z}"]`);

async function apiOverview(page: Page, params: string): Promise<{ nodes: unknown[]; matched: number }> {
  const r = await page.request.get(`./api/c/${CLUSTER}/overview?limit=1&${params}`);
  expect(r.status()).toBe(200);
  return (await r.json()) as { nodes: unknown[]; matched: number };
}

async function apiGrid(page: Page, params: string): Promise<{ cols: { total: number }; matched: number }> {
  const r = await page.request.get(`./api/c/${CLUSTER}/grid?limit=1&col_limit=1&${params}`);
  expect(r.status()).toBe(200);
  return (await r.json()) as { cols: { total: number }; matched: number };
}

test('the API narrows overview and grid nodes by attr and refuses a malformed value', async ({ page }) => {
  await login(page);
  const all = await apiOverview(page, '');
  const dc1 = await apiOverview(page, 'attr=zone:dc1');
  const two = await apiOverview(page, 'attr=zone:dc1,zone:dc2');
  expect(dc1.nodes.length).toBeGreaterThan(0);
  expect(dc1.nodes.length).toBeLessThan(two.nodes.length);
  expect(two.nodes.length).toBeLessThan(all.nodes.length);
  expect((await apiGrid(page, 'attr=zone:dc1')).cols.total).toBe(dc1.nodes.length + 1);
  const bad = await page.request.get(`./api/c/${CLUSTER}/overview?limit=1&attr=zone`, { failOnStatusCode: false });
  expect(bad.status()).toBe(400);
});

test('shard matrix: zone buttons narrow the node rows, several zones are alternatives, a click clears', async ({ page }) => {
  await login(page);
  const s0 = await openMatrix(page);
  await expect(page.getByTestId('zone-filter')).toBeVisible();
  for (const z of ['dc1', 'dc2', 'dc3']) await expect(zoneBtn(page, z)).toHaveAttribute('aria-pressed', 'false');
  const allRows = s0.rows;

  await zoneBtn(page, 'dc1').click();
  await expect(zoneBtn(page, 'dc1')).toHaveAttribute('aria-pressed', 'true');
  const dc1 = await apiOverview(page, 'attr=zone:dc1');
  await expect.poll(async () => (await matrixState(page)).rows).toBe(allRows - ((await apiOverview(page, '')).nodes.length - dc1.nodes.length));

  await zoneBtn(page, 'dc2').click();
  const two = await apiOverview(page, 'attr=zone:dc1,zone:dc2');
  await expect.poll(async () => (await matrixState(page)).rows).toBe(allRows - ((await apiOverview(page, '')).nodes.length - two.nodes.length));

  await zoneBtn(page, 'dc1').click();
  await zoneBtn(page, 'dc2').click();
  await expect.poll(async () => (await matrixState(page)).rows).toBe(allRows);
});

test('density map: zone buttons narrow the node columns, like the node-type buttons', async ({ page }) => {
  await login(page);
  await openGrid(page);
  await expect(page.getByTestId('zone-filter')).toBeVisible();
  const total = (await gridState(page)).cols;
  await zoneBtn(page, 'dc1').click();
  await expect(zoneBtn(page, 'dc1')).toHaveAttribute('aria-pressed', 'true');
  const dc1 = await apiGrid(page, 'attr=zone:dc1');
  await expect.poll(async () => (await gridState(page)).cols).toBe(dc1.cols.total);
  expect(dc1.cols.total).toBeLessThan(total);
  // A zone filter enables "Show empty rows", as a role does.
  await expect(page.getByTestId('show-empty-rows')).toBeEnabled();
  await expect.poll(async () => (await gridState(page)).matched).toBe(dc1.matched);
  await waitGridComplete(page);

  await zoneBtn(page, 'dc1').click();
  await expect.poll(async () => (await gridState(page)).cols).toBe(total);
  await expect(page.getByTestId('show-empty-rows')).toBeDisabled();
});
