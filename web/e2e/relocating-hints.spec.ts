import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The node strip of Relocating / Active (backlog item 13): a legend line and hints that say what the
 * numbers are. Against the mock started with `--relocating 300 --planned 400`. Read only.
 */
test('the node strip explains itself: legend, header hint, byte hint, card tooltips', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  const strip = page.getByTestId('reloc-nodes');
  await expect(strip).toBeVisible();
  await expect(page.getByTestId('reloc-nodes-legend')).toContainText('incoming (this node is the target)');
  await expect(page.getByTestId('reloc-nodes-legend')).toContainText('outgoing (this node is the source)');
  await expect(page.getByTestId('reloc-nodes-legend')).toContainText('bars: number of recoveries');
  await expect(strip.locator('.card').first()).toHaveAttribute('title', /Bars show counts, not bytes/);

  await page.getByTestId('reloc-nodes-legend').getByTestId('hint').first().focus();
  const text = page.getByTestId('hint-text');
  await expect(text).toContainText('count recoveries, not bytes');
  await expect(text).toContainText('TO this node');
  await expect(text).toContainText('FROM this node');
  await expect(text).toContainText('busiest first');
  await page.screenshot({ path: 'e2e/screenshots/relocating-strip-hint-light.png' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.screenshot({ path: 'e2e/screenshots/relocating-strip-hint-dark.png' });
  await page.emulateMedia({ colorScheme: 'light' });
  await page.keyboard.press('Escape');
  await expect(text).toHaveCount(0);

  await page.getByTestId('reloc-totals').getByTestId('hint').hover();
  await expect(page.getByTestId('hint-text')).toContainText('Bytes left to copy');
  await page.mouse.move(0, 0);

  // the numbers of the card are the counts of the API
  const r = await page.request.get(`./api/c/${CLUSTER}/relocations?limit=1`);
  const body = (await r.json()) as { nodes: Array<{ name: string; incoming: number; outgoing: number }> };
  const first = body.nodes[0]!;
  await expect(strip.locator('.card').first().locator('.nm')).toHaveText(first.name);
  await expect(strip.locator('.card').first().locator('.n').first()).toContainText(String(first.incoming));
});
