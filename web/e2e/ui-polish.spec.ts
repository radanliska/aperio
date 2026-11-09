import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Small layout points: the cluster settings table at phone width. (The hint bubbles of the restore
 * dialog are in snapshots.spec.ts, the remembered account check in cluster-auth.spec.ts.)
 */
test('cluster settings at 320 px: every row fits, the key is readable, the actions stay in reach', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/settings`);
  const rows = page.getByTestId('cs-row');
  await expect(rows.first()).toBeVisible();
  const iw = 320;
  const first = (await rows.first().boundingBox())!;
  expect(first.x + first.width).toBeLessThanOrEqual(iw);
  // The column header is gone at this width (every row carries its own labels) and nothing widens the page.
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(iw);
  const n = Math.min(await rows.count(), 6);
  for (let i = 0; i < n; i++) {
    const row = rows.nth(i);
    const key = row.locator('.key code');
    const kb = (await row.locator('.key').boundingBox())!;
    const text = (await key.innerText()).trim();
    // The key is shown in full (not cut to "action...."): its box holds the whole text.
    // (Only for keys that fit 320 px at all: a longer one is cut with an ellipsis and its title holds it.)
    const cut = text.length > 30 ? false : await key.evaluate((el) => el.scrollWidth > el.clientWidth + 1 || (el.parentElement ? el.parentElement.scrollWidth > el.parentElement.clientWidth + 1 : false));
    expect(cut, `key "${text}" is cut`).toBe(false);
    expect(kb.x + kb.width).toBeLessThanOrEqual(iw);
    const val = row.locator('.val input, .val select, .val .ro, .val .switch').first();
    const vb = (await val.boundingBox())!;
    expect(vb.x).toBeGreaterThanOrEqual(0);
    expect(vb.x + vb.width).toBeLessThanOrEqual(iw);
    const rb = (await row.boundingBox())!;
    expect(vb.y + vb.height, 'the value stays inside its row').toBeLessThanOrEqual(rb.y + rb.height + 1);
  }
});
