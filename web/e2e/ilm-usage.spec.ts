import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Retention / Usage switch of the ILM policy table, on the mock with 300 indices of which 60 have a
 * policy (the group "ilm-columns" in scripts/e2e.sh): the sizes are asked for only in the Usage view,
 * the Data column sorts on the server, the choice is remembered, and both views fit a 1366 px window
 * without horizontal scrolling. Elements are found by role and data-testid.
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });
const switchTo = (page: Page, label: 'Retention' | 'Usage') =>
  page.getByTestId('ilm-policy-view-switch').locator('label', { hasText: label }).click();

async function openPolicies(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'ILM');
  await expect(page.getByTestId('ilm-view')).toBeVisible();
  await expect(page.getByTestId('ilm-policy-count')).toHaveText(/\d+ policies/);
  await expect(rows(page).first()).toBeVisible();
}

/** The table's scroller must not scroll sideways. */
async function noSideScroll(page: Page): Promise<void> {
  const overflow = await page.locator('.scroller').first().evaluate((el) => el.scrollWidth - el.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
}

test('the sizes are requested only in the Usage view and the Data column sorts on the server', async ({ page }) => {
  const asked: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/ilm/policies?')) asked.push(r.url());
  });
  await openPolicies(page);
  // Retention (the default): no usage columns, and no size was asked for.
  await expect(page.getByTestId('ilm-policy-view-switch').locator('input[data-view="retention"]')).toBeChecked();
  await expect(page.getByRole('columnheader', { name: /^Retention/ })).toBeVisible();
  await expect(page.getByRole('columnheader', { name: /^Data$|^Data\b/ })).toHaveCount(0);
  expect(asked.some((u) => u.includes('usage=true'))).toBe(false);

  await switchTo(page, 'Usage');
  await expect(page.getByRole('columnheader', { name: /^Indices/ })).toBeVisible();
  const data = page.getByRole('columnheader', { name: /^Data(?! streams)/ });
  await expect(data).toBeVisible();
  await expect(page.getByRole('columnheader', { name: /^Retention/ })).toHaveCount(0);
  await expect.poll(() => asked.some((u) => u.includes('usage=true'))).toBe(true);
  const first = rows(page).filter({ hasText: 'ap-hot-warm-delete' }).getByTestId('ilm-in-use-data');
  await expect(first).toHaveText(/^\d+(\.\d+)? (B|KB|MB|GB|TB|PB)$/);
  await expect(first).toHaveAttribute('title', /^[\d,]+ bytes$/);

  // Biggest first on the first click, then the other way; the server's order is what the table shows.
  await data.getByRole('button').click();
  await expect(data).toHaveAttribute('aria-sort', 'descending');
  await expect(async () => {
    const res = await page.request.get(api('ilm/policies?limit=500&sort=data&dir=desc'));
    expect(res.ok()).toBe(true);
    const body = (await res.json()) as { rows: { name: string; data_bytes: number }[] };
    const sizes = body.rows.map((r) => r.data_bytes);
    expect([...sizes].sort((a, b) => b - a)).toEqual(sizes);
    expect(sizes[0]).toBeGreaterThan(0);
    await expect(rows(page).first()).toContainText(body.rows[0]!.name);
  }).toPass();
  await data.getByRole('button').click();
  await expect(data).toHaveAttribute('aria-sort', 'ascending');
});

test('the choice is remembered and a sort on a column of the other view falls back', async ({ page }) => {
  await openPolicies(page);
  await switchTo(page, 'Usage');
  await page.getByRole('columnheader', { name: /^Data(?! streams)/ }).getByRole('button').click();
  await page.reload();
  await expect(page.getByTestId('ilm-policy-count')).toHaveText(/\d+ policies/);
  await expect(page.getByTestId('ilm-policy-view-switch').locator('input[data-view="usage"]')).toBeChecked();
  await expect(page.getByRole('columnheader', { name: /^Indices/ })).toBeVisible();
  // Back to Retention: the Data sort is dropped (its column is gone) and the retention columns are there.
  await switchTo(page, 'Retention');
  await expect(page.getByRole('columnheader', { name: /^Retention/ })).toBeVisible();
  await expect(page.getByRole('columnheader', { name: /^Policy/ })).toHaveAttribute('aria-sort', 'none');
});

test('both views fit a 1366 x 768 window without horizontal scrolling', async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await openPolicies(page);
  await noSideScroll(page);
  await page.getByTestId('ilm-retention-view').locator('label', { hasText: 'Tiers' }).click();
  await expect(page.getByRole('columnheader', { name: /^Delete after/ })).toBeVisible();
  await noSideScroll(page);
  await switchTo(page, 'Usage');
  await expect(page.getByRole('columnheader', { name: /^Indices/ })).toBeVisible();
  await expect(rows(page).first().getByTestId('ilm-in-use-data')).toBeVisible();
  await noSideScroll(page);
  // The last column (the row actions) is inside the window.
  const box = await rows(page).first().getByTestId('ilm-policy-view').boundingBox();
  expect(box).not.toBeNull();
  expect(box!.x + box!.width).toBeLessThanOrEqual(1366);
});
