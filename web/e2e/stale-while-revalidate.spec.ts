import { expect, test } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';
import { cards } from './overviewhelpers';

/**
 * Stale-while-revalidate (ARCHITECTURE 3.7). The mock holds `_cat/shards` back for 2.5 s
 * (APERIO_MOCK_READ_DELAY_MS, set by scripts/e2e.sh for this spec), so a snapshot refresh takes
 * that long. The first visit of the Overview waits for it (and shows its loading text); once the
 * snapshot is past its interval, a later visit must show the old matrix at once, say how old the
 * data is, and swap in the new data when the refresh has finished.
 */
test('a later visit shows the old data at once and the new data replaces it', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);

  // First visit: nothing is cached, the loading text shows until the matrix arrives.
  await expect(page.getByTestId('matrix-loading')).toBeVisible();
  await expect(cards(page).first()).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('matrix-loading')).toHaveCount(0);
  const first = (await (await page.request.get(`./api/c/${CLUSTER}/summary`)).json()) as { version: number };

  // No timer and no event stream from here on: nothing refreshes the snapshot behind our back.
  await page.getByLabel('Refresh interval').selectOption({ value: '0' });
  await page.goto(`./#/c/${CLUSTER}/console`);
  // The snapshot is fresh for max(interval, 2 x its build time), about 5 s here.
  await page.waitForTimeout(6_500);

  // Later visit: the answer comes from memory while the refresh (2.5 s) runs.
  const asked = Date.now();
  const answered = page.waitForResponse((r) => /\/overview\?/.test(r.url()));
  await goToTab(page, 'Overview');
  const response = await answered;
  expect(Date.now() - asked, 'the overview did not wait for the refresh').toBeLessThan(1_500);
  expect(response.headers()['x-aperio-data-state']).toBe('refreshing');
  await expect(cards(page).first()).toBeVisible({ timeout: 3_000 });
  await expect(page.getByTestId('matrix-loading')).toHaveCount(0);

  // The top bar says what is on screen.
  const note = page.getByTestId('data-age');
  await expect(note).toBeVisible({ timeout: 3_000 });
  await expect(note).toContainText('data from');

  // The new data arrives by itself (the catch-up asks again), the note goes away, and the
  // matrix stayed on screen the whole time.
  await expect(note).toHaveCount(0, { timeout: 20_000 });
  await expect(cards(page).first()).toBeVisible();
  const later = (await (await page.request.get(`./api/c/${CLUSTER}/summary`)).json()) as { version: number };
  expect(later.version).toBeGreaterThan(first.version);
});
