import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * An account that may not call the allocation explain API (scripts/e2e.sh group
 * `relocating-planned-reasons-denied`, the mock refuses `/_cluster/allocation/explain`): the plan and its
 * list stay, the reasons say which privilege is missing instead of staying blank.
 */
test('a refused explain API leaves the list and names the privilege', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating/planned`);
  await expect(page.getByTestId('planned-stats')).toContainText('to move');
  const box = page.getByTestId('planned-reasons-denied');
  await expect(box).toBeVisible();
  await expect(box).toContainText('cluster:monitor/allocation/explain');
  await expect(box).toContainText('"monitor"');
  await expect(page.getByTestId('planned-why').first()).toHaveAttribute('data-state', 'denied');
  await expect(page.getByTestId('planned-count')).toContainText('planned moves');
  await expect(page.getByTestId('planned-blocked')).toHaveCount(0);
});
