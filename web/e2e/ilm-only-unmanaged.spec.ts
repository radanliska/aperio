import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The "only unmanaged" mode of ILM > Indices (mock with `--ilm-managed 60`): the server filters the
 * cached table, the filter can be switched off again, it excludes "include unmanaged" and "only errors", and the
 * health check finding "Indices without an ILM policy" links to the filtered table.
 */
test('only unmanaged lists just the indices without a policy and can be removed again', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/ilm/indices`);
  await expect(page.getByTestId('ilm-indices')).toBeVisible();
  await expect(page.getByTestId('ilm-index-count')).toContainText(/indices|index/);
  const managedCount = await page.getByTestId('ilm-index-count').innerText();

  await page.getByTestId('ilm-index-only-unmanaged').check();
  await expect(page.getByTestId('ilm-index-unmanaged')).toBeDisabled();
  await expect(page.getByTestId('ilm-index-errors')).toBeDisabled();
  await expect(page.getByTestId('ilm-index-count')).not.toHaveText(managedCount);
  const rows = page.locator('[data-testid="ilm-indices"] [role="row"]').filter({ hasText: 'no policy' });
  await expect(rows.first()).toBeVisible();
  // Every row that is rendered has no policy.
  const body = page.locator('[data-testid="ilm-indices"] .body [role="row"]');
  expect(await body.count()).toBeGreaterThan(0);
  expect(await rows.count()).toBe(await body.count());

  // The same through the API, with the validation of conflicting filters.
  const ok = await page.request.get(`./api/c/${CLUSTER}/ilm/indices?only_unmanaged=true&limit=5`);
  expect(ok.status()).toBe(200);
  const bad = await page.request.get(`./api/c/${CLUSTER}/ilm/indices?only_unmanaged=true&only_errors=true`);
  expect(bad.status()).toBe(400);

  // Removing the filter brings the managed indices back.
  await page.getByTestId('ilm-index-only-unmanaged').uncheck();
  await expect(page.getByTestId('ilm-index-count')).toHaveText(managedCount);
});

test('the route argument opens the table already filtered', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/ilm/unmanaged`);
  await expect(page.getByTestId('ilm-index-only-unmanaged')).toBeChecked();
  await expect(page.getByTestId('ilm-index-reset')).toBeVisible();
  await page.getByTestId('ilm-index-reset').click();
  await expect(page.getByTestId('ilm-index-only-unmanaged')).not.toBeChecked();
});
