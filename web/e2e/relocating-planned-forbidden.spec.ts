import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * An account that may not read the internal desired-balance API (a 403, the mock started with
 * `--desired-balance forbidden`, scripts/e2e.sh group `relocating-planned-forbidden`): the Planned tab
 * names the privilege that is missing instead of guessing.
 */
test('a refused desired balance names the manage privilege', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating/planned`);
  const box = page.getByTestId('planned-unavailable');
  await expect(box).toContainText('Planned moves are not available');
  await expect(box).toContainText('"manage"');
  await expect(box).toContainText('cluster:admin/desired_balance/get');
  await expect(box).toContainText('"monitor" is not enough');
  await expect(page.getByTestId('planned-eta')).toHaveCount(0);
});
