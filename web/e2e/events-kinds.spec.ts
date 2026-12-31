import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/** The Events screen filters by event kind: one toggle chip per kind, all on by default, kept across a reload. */
test('kind chips toggle, persist, and fit a 320 px window', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await page.addInitScript(() => localStorage.setItem('ap.refreshMs', '5000'));
  await login(page);
  await page.goto(`#/c/${CLUSTER}/events`);
  const group = page.getByRole('group', { name: 'Filter by event kind' });
  const chips = group.getByRole('button');
  await expect(chips).toHaveCount(12);
  for (const chip of await chips.all()) await expect(chip).toHaveAttribute('aria-pressed', 'true');
  const moved = group.locator('[data-kind="shard_moved"]');
  await moved.focus();
  await page.keyboard.press('Enter');
  await expect(moved).toHaveAttribute('aria-pressed', 'false');
  await page.reload();
  await expect(group.locator('[data-kind="shard_moved"]')).toHaveAttribute('aria-pressed', 'false');
  await expect(group.locator('[data-kind="index_added"]')).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect(group.locator('[data-kind="shard_moved"]')).toHaveAttribute('aria-pressed', 'true');
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
});
