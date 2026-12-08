import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The quiet and the degraded states of the Relocating tab, against a small mock started with
 * `--relocating 0 --desired-balance not-found` (scripts/e2e.sh group `relocating-states`): nothing is
 * being recovered, and the internal desired-balance API answers 404 like an Elasticsearch without it.
 */
test('nothing relocating: the empty state explains itself and points at the limits and the Planned tab', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('reloc-moving')).toHaveText('0');
  await expect(page.getByTestId('reloc-idle')).toContainText('Nothing is relocating.');
  await expect(page.getByRole('table')).toHaveCount(0);
  await expect(page.getByRole('grid')).toHaveCount(0);
  await expect(page.getByTestId('reloc-nodes')).toHaveCount(0);
  await expect(page.getByTestId('reloc-settings')).toContainText('recoveries per node');
  await expect(page.getByTestId('reloc-count')).toHaveText('0 recoveries');
  await page.screenshot({ path: 'e2e/screenshots/relocating-empty-light.png' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.screenshot({ path: 'e2e/screenshots/relocating-empty-dark.png' });
});

test('the internal API is unavailable: the Planned tab says why, keeps the note, and is marked on the tab bar', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('sub-planned')).not.toContainText('unavailable');
  await page.getByTestId('sub-planned').click();
  await expect(page.getByTestId('planned-unavailable')).toBeVisible();
  await expect(page.getByTestId('planned-unavailable')).toContainText('Planned moves are not available');
  await expect(page.getByTestId('planned-unavailable')).toContainText('answered 404');
  await expect(page.getByTestId('planned-note')).toContainText('no stability guarantee');
  await expect(page.getByTestId('sub-planned')).toContainText('(unavailable)');
  await expect(page.getByTestId('planned-stats')).toHaveCount(0);
  await page.screenshot({ path: 'e2e/screenshots/relocating-planned-unavailable.png' });
  // The Active tab does not depend on it.
  await page.getByTestId('sub-active').click();
  await expect(page.getByTestId('reloc-moving')).toHaveText('0');
  await expect(page.getByTestId('sub-planned')).toContainText('(unavailable)');
});
