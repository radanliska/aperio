import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, counts, login, waitForRows, goToTab } from './helpers';

/** Role buttons of the Nodes tab against the synthetic cluster (200 nodes: hot, warm, cold, master, data, coordinating). */
const role = (page: Page, name: string) => page.locator(`[data-testid="role-filter"] [data-role="${name}"]`);
const mode = (page: Page, name: 'or' | 'and') => page.locator(`[data-testid="role-filter"] [data-mode="${name}"]`);
const names = (page: Page) => page.locator('.body [role="row"] .namelink').allInnerTexts();

test('role buttons filter the node list, with an AND / OR switch and a reset', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await waitForRows(page);
  const all = await counts(page);
  expect(all.total).toBe(200);
  await expect(mode(page, 'or')).toHaveAttribute('aria-pressed', 'true');
  for (const r of ['hot', 'warm', 'cold', 'frozen', 'content', 'data', 'ingest', 'master', 'ml', 'transform', 'remote', 'coordinating']) {
    await expect(role(page, r)).toHaveAttribute('aria-pressed', 'false');
  }

  // One role: only hot nodes are listed.
  await role(page, 'hot').click();
  await expect(role(page, 'hot')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(async () => (await counts(page)).matched).toBeLessThan(all.total);
  const hot = (await counts(page)).matched;
  expect(hot).toBeGreaterThan(0);
  await waitForRows(page);
  expect((await names(page)).every((n) => n.startsWith('es-hot-'))).toBe(true);

  // OR (default): hot or master.
  await role(page, 'master').click();
  await expect.poll(async () => (await counts(page)).matched).toBeGreaterThan(hot);
  const either = (await counts(page)).matched;
  expect(either).toBe(hot + 3);

  // AND: no node is hot and master at once.
  await mode(page, 'and').click();
  await expect(mode(page, 'and')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByText('No nodes match the filter.')).toBeVisible();
  await expect.poll(async () => (await counts(page)).matched).toBe(0);

  // The selection is not carried between tabs (backlog item 16): it starts fresh when the tab is
  // entered again. The name box would be kept (see node-type-filter.spec.ts).
  await goToTab(page, 'Indices');
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/indices`));
  await page.getByRole('link', { name: 'Nodes', exact: true }).click();
  await expect(role(page, 'hot')).toHaveAttribute('aria-pressed', 'false');
  await expect(mode(page, 'or')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(async () => (await counts(page)).matched).toBe(all.total);
  await role(page, 'hot').click();
  await role(page, 'master').click();
  await mode(page, 'and').click();
  await expect.poll(async () => (await counts(page)).matched).toBe(0);

  // AND with ingest: only some hot nodes have the ingest role.
  await role(page, 'master').click();
  await role(page, 'ingest').click();
  await expect.poll(async () => (await counts(page)).matched).toBeGreaterThan(0);
  const both = (await counts(page)).matched;
  expect(both).toBeLessThan(hot);
  await waitForRows(page);
  expect((await names(page)).every((n) => n.startsWith('es-hot-'))).toBe(true);

  // Coordinating-only nodes.
  await role(page, 'hot').click();
  await role(page, 'ingest').click();
  await mode(page, 'or').click();
  await role(page, 'coordinating').click();
  await expect.poll(async () => (await counts(page)).matched).toBeGreaterThan(0);
  await waitForRows(page);
  expect((await counts(page)).matched).toBeLessThan(20);
  expect((await names(page)).every((n) => n.startsWith('es-coord-'))).toBe(true);
  await page.screenshot({ path: 'e2e/screenshots/nodes-roles.png' });

  // Reset filters clears the roles and the switch.
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect(role(page, 'coordinating')).toHaveAttribute('aria-pressed', 'false');
  await expect(mode(page, 'or')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(async () => (await counts(page)).matched).toBe(all.total);
  await expect(page.getByRole('button', { name: 'Reset filters' })).toHaveCount(0);
});

/** The zone attribute of the synthetic cluster: three zones in turn (dc1, dc2, dc3). */
test('a Zone column and zone buttons filter the node list (OR), and reset on tab change', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await waitForRows(page);
  const all = await counts(page);
  const zone = (name: string) => page.locator(`[data-testid="zone-filter"] [data-zone="${name}"]`);
  await expect(page.getByRole('columnheader', { name: 'Zone' })).toBeVisible();
  await expect(zone('dc1')).toBeVisible();
  await expect(zone('dc3')).toHaveAttribute('aria-pressed', 'false');

  await zone('dc1').click();
  await expect(zone('dc1')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(async () => (await counts(page)).matched).toBeLessThan(all.total);
  const one = (await counts(page)).matched;
  expect(one).toBeGreaterThan(0);
  await waitForRows(page);
  const zones = await page.locator('.body [role="row"] [data-testid="node-zone"]').allInnerTexts();
  expect(zones.length).toBeGreaterThan(0);
  expect(zones.every((z) => z === 'dc1')).toBe(true);

  // OR: a second zone widens the list; combined with a role it narrows again.
  await zone('dc2').click();
  await expect.poll(async () => (await counts(page)).matched).toBeGreaterThan(one);
  const two = (await counts(page)).matched;
  await role(page, 'hot').click();
  await expect.poll(async () => (await counts(page)).matched).toBeLessThan(two);

  // Not carried between tabs.
  await goToTab(page, 'Indices');
  await page.getByRole('link', { name: 'Nodes', exact: true }).click();
  await expect(zone('dc1')).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(async () => (await counts(page)).matched).toBe(all.total);

  // The filter fits a phone: nothing overflows the page horizontally.
  await page.setViewportSize({ width: 400, height: 800 });
  await expect(zone('dc2')).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('the Shards column counts the shard copies per node and sorts server-side', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await waitForRows(page);
  await expect(page.getByRole('columnheader', { name: /Shards/ })).toBeVisible();
  const first = page.locator('.body [role="row"]').filter({ has: page.getByTestId('node-shards') }).first();
  await expect(first.getByTestId('node-shards')).toHaveAttribute('title', /\d+ primaries, \d+ replicas/);

  const shardCounts = async () =>
    (await page.getByTestId('node-shards').allInnerTexts()).map((t) => Number(t.replace(/,/g, '')));
  await page.getByRole('button', { name: /^Shards/ }).click();
  await expect(page.getByRole('columnheader', { name: /Shards/ })).toHaveAttribute('aria-sort', 'descending');
  await expect.poll(async () => {
    const c = await shardCounts();
    return c.length > 3 && c.every((v, i) => i === 0 || c[i - 1] >= v) && c[0] > 0;
  }).toBe(true);
  await page.getByRole('button', { name: /^Shards/ }).click();
  await expect(page.getByRole('columnheader', { name: /Shards/ })).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(async () => {
    const c = await shardCounts();
    return c.length > 3 && c.every((v, i) => i === 0 || c[i - 1] <= v);
  }).toBe(true);
});
