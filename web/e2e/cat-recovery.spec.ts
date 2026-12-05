import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/** The "Active only" box of the Cat tab for `recovery` (`active_only=true`), against the synthetic cluster. */
const rowsText = async (page: Page): Promise<number> => {
  const text = (await page.getByTestId('cat-count').innerText()).replace(/,/g, '');
  const m = /(\d+)(?: of (\d+))? rows/.exec(text);
  return m ? Number(m[1]) : -1;
};
const box = (page: Page) => page.getByTestId('cat-active-only');

test('Active only is shown for recovery only, checked every time it is opened, and filters with active_only=true', async ({ page }) => {
  await login(page);
  const catRequests: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/cat/')) catRequests.push(r.url());
  });
  await page.goto(`./#/c/${CLUSTER}/cat`);
  await expect(page.getByTestId('cat-api')).toBeEnabled();

  await page.getByTestId('cat-api').selectOption('shards');
  await expect(box(page)).toHaveCount(0);
  await page.getByTestId('cat-api').selectOption('recovery');
  await expect(box(page)).toBeVisible();
  await expect(box(page)).toBeChecked();
  await expect(page.getByLabel('Active only')).toBeVisible();
  await expect.poll(() => catRequests.some((u) => u.includes('/cat/recovery') && u.includes('active_only=true'))).toBe(true);
  expect(catRequests.filter((u) => u.includes('active_only=true')).every((u) => u.includes('offset=0'))).toBe(true);
  await expect.poll(() => rowsText(page)).toBeGreaterThan(0);
  const active = await rowsText(page);

  // Unticking brings the finished ones back.
  await box(page).uncheck();
  await expect.poll(() => rowsText(page)).toBeGreaterThan(active);

  // Another API never receives the parameter (the server would answer 400).
  await page.getByTestId('cat-api').selectOption('nodes');
  await expect(box(page)).toHaveCount(0);
  await expect.poll(() => rowsText(page)).toBeGreaterThan(0);
  expect(catRequests.some((u) => u.includes('/cat/nodes') && u.includes('active_only'))).toBe(false);

  // Nothing is remembered: back on recovery the box is checked again, also after a reload.
  await page.getByTestId('cat-api').selectOption('recovery');
  await expect(box(page)).toBeChecked();
  await box(page).uncheck();
  await page.reload();
  await page.getByTestId('cat-api').selectOption('recovery');
  await expect(box(page)).toBeChecked();
  expect(await page.evaluate(() => localStorage.getItem('ap.catActiveOnly'))).toBeNull();
});

test('no active recoveries: a clear message instead of an empty table', async ({ page }) => {
  await login(page);
  // A cluster at rest answers `[]` (no rows, so no columns) for active_only=true.
  await page.route('**/cat/recovery?*active_only=true*', async (route) => {
    const res = await route.fetch({ headers: { ...route.request().headers(), 'accept-encoding': 'identity' } });
    const w = await res.json();
    await route.fulfill({
      response: res,
      json: { ...w, columns: [], rows: [], total: 0, matched: 0, truncated: false },
    });
  });
  await page.goto(`./#/c/${CLUSTER}/cat`);
  await page.getByTestId('cat-api').selectOption('recovery');
  await expect(page.getByTestId('cat-active-only')).toBeChecked();
  await expect(page.getByText('No active recoveries.')).toBeVisible();
  await expect(page.getByTestId('cat-count')).toContainText('0 rows');
  await page.screenshot({ path: 'e2e/screenshots/cat-recovery-empty.png' });
  // Filtering text over an empty table keeps the explanation honest.
  await page.getByPlaceholder(/Filter rows/).fill('zzz');
  await expect(page.getByText('No rows match the filter.')).toBeVisible();
});
