import { expect, test } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Allocation screen for an account that may not explain shards and may not read the desired balance (scripts/e2e.sh
 * group `allocation-denied`: the mock refuses `/_cluster/allocation/explain` and answers 403 to
 * `GET _internal/desired_balance`). The screen stays up: the list comes from the cluster snapshot, the reasons fall back to
 * the snapshot's reason code rated as a guess, and two notices name the privileges to ask for. The screen is read-only, so
 * there is no control to disable; the filter and the picker keep working.
 */
test('refused explain and desired balance leave the list and name the privileges', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Allocation');
  await expect(page.getByTestId('alloc-view')).toBeVisible();
  await expect(page.getByTestId('alloc-table')).toBeVisible();

  const explain = page.getByTestId('alloc-note-explain');
  await expect(explain).toBeVisible();
  await expect(explain).toContainText('did not let this account explain shards');
  await expect(explain).toContainText('cluster:monitor/allocation/explain');
  const desired = page.getByTestId('alloc-note-desired');
  await expect(desired).toBeVisible();
  await expect(desired).toContainText('not listed');
  await expect(desired).toContainText('cluster:admin/desired_balance/get');

  // the unassigned shards are listed with the reason of the snapshot, rated as a guess, not blank
  const rows = page.getByTestId('alloc-row');
  expect(await rows.count()).toBeGreaterThan(3);
  await expect(rows.first().locator('td.reason')).not.toBeEmpty();
  const badges = await rows.getByTestId('alloc-certainty').allInnerTexts();
  expect(badges.length).toBeGreaterThan(0);
  for (const t of badges) expect(t).toMatch(/^U4 Possible$/);
  await expect(page.getByTestId('alloc-summary')).toContainText(/unassigned/);

  // an error screen would hide the table: neither an error view nor a page error appears, and a row still expands
  await expect(page.getByRole('alert').filter({ hasText: 'Request failed' })).toHaveCount(0);
  await rows.first().getByTestId('alloc-expand').click();
  await expect(page.getByTestId('alloc-more').first()).toBeVisible();

  // the filter still works
  await page.getByTestId('alloc-index').fill('no-such-index-anywhere');
  await expect(page.getByTestId('alloc-empty')).toContainText('No shard matches the filters.');
  expect(errors).toEqual([]);
});
