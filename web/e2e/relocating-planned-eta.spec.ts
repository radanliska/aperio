import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The time to balance on the Planned sub-tab, against a small mock started with
 * `--relocating 0 --planned 300` (scripts/e2e.sh group `relocating-planned-eta`): nothing runs, so the
 * range comes from the recovery limits, and it needs three samples (three refreshes, at least 5 s
 * apart: the planned answer is cached for 5 s) before it is shown.
 */
test('the range appears after three refreshes, from the recovery limits, and the hint says so', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating/planned`);
  const eta = page.getByTestId('planned-eta');
  await expect(eta).toContainText('time to balance');
  await expect(page.getByTestId('planned-stats')).toContainText('planned moves');
  // Never a single number: a range ("5 min - 6 min"), or a rounded "about" when the ends round alike.
  const span = String.raw`\d+ (?:s|min|h|d)(?: \d+ (?:s|min|h))?`;
  const range = new RegExp(`(?:${span} - ${span}|about ${span}|under 5 s)`);
  for (let i = 0; i < 14; i++) {
    if (range.test(await eta.innerText())) break;
    await expect(eta).toContainText('cannot estimate yet');
    await page.locator('.toolbar').getByRole('button', { name: 'Refresh', exact: true }).click();
    await page.waitForTimeout(5500);
  }
  await expect(eta).toContainText(range);
  await eta.getByTestId('hint').hover();
  const hint = page.getByTestId('hint-text');
  await expect(hint).toContainText('recovery limits');
  await expect(hint).toContainText('+-10 %');
  await expect(hint).toContainText('a few percent above');
  await page.screenshot({ path: 'e2e/screenshots/relocating-planned-eta.png', clip: { x: 0, y: 120, width: 1440, height: 260 } });
});
