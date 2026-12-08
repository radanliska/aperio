import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The Relocating tab against the synthetic cluster started with `--relocating 300 --planned 400`
 * (scripts/e2e.sh group `relocating`): 300 shards moving with progress that advances with the clock,
 * and 400 planned moves in the mock's desired balance.
 */
const MOVING = 300;
const PLANNED = 400;

const rows = (page: Page) => page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)');
const bars = (page: Page) => page.locator('.body [role="row"] [role="progressbar"]');
const num = (s: string) => Number(s.replace(/,/g, ''));

async function openActive(page: Page): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('reloc-moving')).toHaveText(/^\d/);
  await expect(rows(page).first()).toBeVisible();
}

test('the tab lists the active moves with progress, totals, the per-node strip, filter, sort, and a detail panel', async ({ page }) => {
  await login(page);
  await openActive(page);
  await expect(page.getByTestId('nav-group-monitor')).toHaveAttribute('aria-label', /current screen: Relocating/);
  await expect(page.getByTestId('sub-active')).toHaveAttribute('aria-current', 'page');

  // Totals: every move is a confirmed relocation; the count text says how many recoveries there are.
  expect(num(await page.getByTestId('reloc-moving').innerText())).toBe(MOVING);
  await expect(page.getByTestId('reloc-count')).toHaveText(`${MOVING} recoveries`);
  await expect(page.getByTestId('reloc-totals')).toContainText('left of');
  await expect(page.getByRole('columnheader', { name: /Estimated/ })).toBeVisible();
  await expect(page.getByTestId('reloc-overall-eta')).toContainText(/left at|measuring/);

  // Rows: a progress bar with a numeric value, a source, an arrow and a target.
  expect(await rows(page).count()).toBeGreaterThan(5);
  const first = bars(page).first();
  const now = Number(await first.getAttribute('aria-valuenow'));
  expect(now).toBeGreaterThanOrEqual(0);
  expect(now).toBeLessThanOrEqual(100);
  await expect(rows(page).first().locator('.arrow')).toContainText('→');
  await expect(rows(page).first()).toContainText('relocation');

  // The per-node strip: cards with incoming and outgoing counts, collapsed to a dozen.
  const cards = page.getByTestId('reloc-nodes').locator('.card');
  expect(await cards.count()).toBe(12);
  await page.getByTestId('reloc-nodes').getByRole('button', { name: /Show (all|the busiest)/ }).click();
  expect(await cards.count()).toBeGreaterThan(12);
  await page.getByTestId('reloc-nodes').getByRole('button', { name: 'Show fewer nodes' }).click();

  // The limits strip shows the effective throttling values.
  const limits = page.getByTestId('reloc-settings');
  await expect(limits.locator('[data-key="cluster.routing.allocation.node_concurrent_recoveries"] .v')).toHaveText('2');
  await expect(limits.locator('[data-key="indices.recovery.max_bytes_per_sec"] .v')).toHaveText('40mb');
  await expect(page.getByTestId('reloc-why')).toHaveCount(0);

  // Sorting by progress: descending first (the biggest first), then ascending.
  const progressOf = async () =>
    (await bars(page).evaluateAll((els) => els.slice(0, 8).map((e) => Number(e.getAttribute('aria-valuenow')))));
  await page.getByRole('button', { name: /Bytes copied/ }).click();
  await expect(page.getByRole('columnheader', { name: /Bytes copied/ })).toHaveAttribute('aria-sort', 'descending');
  await expect.poll(async () => {
    const p = await progressOf();
    return p.length > 1 && p.every((v, i) => i === 0 || p[i - 1]! >= v);
  }).toBe(true);
  await page.getByRole('button', { name: /Bytes copied/ }).click();
  await expect(page.getByRole('columnheader', { name: /Bytes copied/ })).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(async () => {
    const p = await progressOf();
    return p.length > 1 && p.every((v, i) => i === 0 || p[i - 1]! <= v);
  }).toBe(true);

  // The filter narrows the table (by target node) and says how many of the total.
  const target = (await rows(page).first().locator('.cell').nth(5).innerText()).replace('→', '').trim();
  expect(target).not.toBe('');
  await page.getByTestId('reloc-filter').fill(target);
  await expect(page.getByTestId('reloc-count')).toHaveText(new RegExp(`^\\d+ of ${MOVING} recoveries$`));
  await expect(page.getByTestId('reloc-moving')).toHaveText(String(MOVING)); // totals ignore the filter
  await page.getByTestId('reloc-filter').fill('no-such-index-anywhere');
  await expect(page.getByText('No active move matches the filter.')).toBeVisible();
  await page.getByTestId('reloc-filter').fill('');
  await expect(page.getByTestId('reloc-count')).toHaveText(`${MOVING} recoveries`);

  // A click on an index opens the panel; the explain runs on demand.
  const idx = rows(page).first().locator('button.idx');
  const name = (await idx.innerText()).trim();
  await idx.click();
  const panel = page.getByTestId('reloc-panel');
  await expect(panel).toBeVisible();
  await expect(panel).toContainText(name);
  await expect(panel.getByRole('progressbar')).toBeVisible();
  await expect(page.getByTestId('explain-result')).toHaveCount(0);
  await page.getByTestId('explain-run').click();
  await expect(page.getByTestId('explain-result')).toBeVisible();
  await expect(page.getByTestId('explain-result')).toContainText('May it stay on its node?');
  await panel.getByRole('button', { name: 'Close panel' }).click();
  await expect(panel).toHaveCount(0);
});

test('the Planned sub-tab: a note, the desired-balance stats, the list, and the panel; its URL works as a deep link', async ({ page }) => {
  await login(page);
  await openActive(page);
  await page.getByTestId('sub-planned').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/relocating/planned$`));
  await expect(page.getByTestId('planned-note')).toContainText('no stability guarantee');
  await expect(page.getByTestId('planned-stats')).toContainText('planned moves');
  await expect(page.getByTestId('planned-stats')).toContainText('undesired allocations');
  await expect(page.getByTestId('planned-stats')).toContainText('converged');
  await expect(rows(page).first()).toBeVisible();
  await expect(page.getByTestId('planned-count')).toContainText(`${PLANNED} planned moves`);
  expect(await rows(page).count()).toBeGreaterThan(5);
  await expect(rows(page).first().locator('.arrow')).toContainText('→');

  // Filter by node, sort by target.
  const to = (await rows(page).first().locator('.cell').nth(3).innerText()).replace('→', '').trim();
  await page.getByTestId('planned-filter').fill(to);
  await expect(page.getByTestId('planned-count')).toHaveText(new RegExp(`^\\d+ of ${PLANNED} planned moves\\??\\s*$`));
  await page.getByTestId('planned-filter').fill('');
  await page.getByRole('columnheader', { name: /To/ }).getByRole('button').click();
  await expect(page.getByRole('columnheader', { name: /To/ })).toHaveAttribute('aria-sort', 'ascending');

  // Panel with the planned from -> to and the explain.
  await rows(page).first().locator('button.idx').click();
  const panel = page.getByTestId('reloc-panel');
  await expect(panel).toContainText('Planned by the master');
  await page.getByTestId('explain-run').click();
  await expect(page.getByTestId('explain-result')).toBeVisible();

  // A deep link opens the sub-tab directly, and Active is one click away.
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await page.goto(`./#/c/${CLUSTER}/relocating/planned`);
  await expect(page.getByTestId('planned-note')).toBeVisible();
  await expect(page.getByTestId('sub-planned')).toHaveAttribute('aria-current', 'page');
  await page.getByTestId('sub-active').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/relocating$`));
  await expect(page.getByTestId('reloc-moving')).toHaveText(String(MOVING));
});

test('screenshots in light and dark', async ({ page }) => {
  await login(page);
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.goto(`./#/c/${CLUSTER}/indices`);
    await page.reload(); // a fresh view state: the sort and the panel of the first round are gone
    await openActive(page);
    await page.getByRole('button', { name: /Bytes copied/ }).click();
    await expect(page.getByRole('columnheader', { name: /Bytes copied/ })).toHaveAttribute('aria-sort', 'descending');
    await expect(rows(page).first()).toBeVisible();
    await page.screenshot({ path: `e2e/screenshots/relocating-active-${scheme}.png` });
    await rows(page).nth(2).locator('button.idx').click();
    await page.getByTestId('explain-run').click();
    await expect(page.getByTestId('explain-result')).toBeVisible();
    await page.screenshot({ path: `e2e/screenshots/relocating-panel-${scheme}.png` });
    await page.getByTestId('sub-planned').click();
    await expect(page.getByTestId('planned-stats')).toContainText('converged');
    await expect(rows(page).first()).toBeVisible();
    await page.screenshot({ path: `e2e/screenshots/relocating-planned-${scheme}.png` });
  }
});
