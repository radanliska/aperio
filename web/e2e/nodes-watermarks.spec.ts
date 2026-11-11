import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login, waitForRows } from './helpers';

/** Disk watermarks on the Nodes tab (ticks on the bar, "to watermark" column and sort) against the mock. */
const header = (page: Page) => page.getByRole('columnheader', { name: /To watermark/ });
const texts = (page: Page) => page.getByTestId('node-to-mark').allInnerTexts();

async function openNodes(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await waitForRows(page);
  await expect(header(page)).toBeVisible();
}

test('the Disk column marks the watermarks and the next column says how far each node is', async ({ page }) => {
  await openNodes(page);
  await expect(page.getByTestId('nodes-marks-note')).toContainText('read from the cluster settings: low 85%, high 90%, flood stage 95%');
  const row = page.locator('.body [role="row"]').filter({ has: page.getByTestId('node-to-mark') }).first();
  await expect(row.locator('[data-mark="low"]')).toHaveCount(1);
  await expect(row.locator('[data-mark="high"]')).toHaveCount(1);
  await expect(row.locator('[data-mark="flood"]')).toHaveCount(1);
  await expect(row.locator('[data-mark="low"]')).toHaveAttribute('title', /low watermark: 85% used/);
  const all = await texts(page);
  expect(all.length).toBeGreaterThan(3);
  expect(all.every((t) => /to (low|high|flood stage)$|^over flood stage$|^—$/.test(t))).toBe(true);
});

test('sorting by to watermark runs on the server and a lower mark changes the figures', async ({ page }) => {
  await openNodes(page);
  await header(page).getByRole('button').click();
  await expect(header(page)).toHaveAttribute('aria-sort', 'ascending');
  await header(page).getByRole('button').click();
  await expect(header(page)).toHaveAttribute('aria-sort', 'descending');

  // Lower the low watermark through the settings API: the small disks are over it afterwards (the
  // multi-terabyte nodes are not, the 200 GB max headroom of a percentage mark caps the free space needed).
  const put = await page.request.put(`./api/c/${CLUSTER}/settings`, {
    data: { persistent: { 'cluster.routing.allocation.disk.watermark.low': '1%' } },
    headers: { 'content-type': 'application/json', 'x-requested-with': 'aperio' },
  });
  expect(put.status()).toBe(200);
  await page.reload();
  await waitForRows(page);
  await expect(page.getByTestId('nodes-marks-note')).toContainText('low 1%');
  await expect.poll(async () => (await texts(page)).filter((t) => t.startsWith('over low')).length).toBeGreaterThan(0);
  const over = page.getByTestId('node-to-mark').filter({ hasText: /^over low/ }).first();
  await expect(over).toHaveClass(/warn|crit/);
});
