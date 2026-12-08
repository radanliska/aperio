import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Allocation screen (`#/c/<id>/allocation`, menu Monitor): the shards that are not where they should be, the
 * index and node filters, sorting by every column, an expanded row with its findings and the setting link, the
 * certainty badge with words, the picker for any single shard, and the cards below 800 px. Runs against the
 * synthetic mock (the generated cluster has unassigned shards, and the mock answers the allocation explain API);
 * `scripts/e2e.sh` does not run it yet, so run it by hand:
 *   npx playwright test allocation --config web/playwright.config.ts   (with APERIO_E2E_URL pointing at ap-server)
 */
test.describe.configure({ mode: 'serial' });

async function openAllocation(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Allocation');
  await expect(page.getByTestId('alloc-view')).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/allocation$`));
  await expect(page.getByTestId('alloc-table')).toBeVisible();
}

const rows = (page: Page) => page.getByTestId('alloc-row');

test('lists the unassigned shards with a reason and a certainty in words', async ({ page }) => {
  await openAllocation(page);
  await expect(page.getByTestId('alloc-summary')).toContainText(/[\d,]+ shards, [\d,]+ unassigned/);
  expect(await rows(page).count()).toBeGreaterThan(3);
  expect(await rows(page).count()).toBeLessThanOrEqual(25);
  const badges = await rows(page).getByTestId('alloc-certainty').allInnerTexts();
  expect(badges.length).toBeGreaterThan(0);
  for (const t of badges) expect(t).toMatch(/^U[1-5] (Confirmed|Very likely|Likely|Possible|Guess)$/);
  await expect(rows(page).first().locator('td.reason')).not.toBeEmpty();
});

test('every column header is sortable and a click on one marks it', async ({ page }) => {
  await openAllocation(page);
  const headers = page.locator('[data-testid="alloc-table"] thead th');
  expect(await headers.count()).toBe(9);
  for (const key of ['index', 'shard', 'copy', 'state', 'node', 'desired', 'reason', 'uncertainty', 'setting']) {
    const th = page.locator(`[data-testid="alloc-table"] thead th:has(button[data-sort-key="${key}"])`);
    await th.locator('button[data-sort-key]').click();
    await expect(th).toHaveAttribute('aria-sort', /ascending|descending/);
  }
  // the server sorts the shard columns: the rows of the page follow the index names, one way or the other
  const index = page.locator('[data-testid="alloc-table"] thead th:has(button[data-sort-key="index"])');
  await index.locator('button[data-sort-key]').click();
  await expect(index).toHaveAttribute('aria-sort', 'ascending');
  await expect
    .poll(async () => {
      const names = await rows(page).locator('th .mono').allInnerTexts();
      // the server compares the lower-cased names byte by byte
      const sorted = [...names].sort((a, b) => (a.toLowerCase() < b.toLowerCase() ? -1 : a.toLowerCase() > b.toLowerCase() ? 1 : 0));
      return JSON.stringify(names) === JSON.stringify(sorted);
    })
    .toBe(true);
});

test('an expanded row shows the findings, the fix, the setting link, and the node groups', async ({ page }) => {
  await openAllocation(page);
  await rows(page).first().getByTestId('alloc-expand').click();
  const more = page.getByTestId('alloc-more').first();
  await expect(more).toBeVisible();
  await expect(more.getByTestId('alloc-verdict')).toContainText('Verdict:');
  await expect(more.getByTestId('alloc-finding').first()).toContainText('What to do:');
  await expect(more.getByTestId('alloc-groups')).toBeVisible();
  const link = more.getByTestId('alloc-setting-link').first();
  if ((await link.count()) > 0) {
    const href = (await link.getAttribute('href')) ?? '';
    expect(href).toMatch(/#\/c\/[^/]+\/(settings\?q=|index\/)/);
  }
  await rows(page).first().getByTestId('alloc-expand').click();
  await expect(page.getByTestId('alloc-more')).toHaveCount(0);
});

test('the index filter narrows the list and an unknown name empties it', async ({ page }) => {
  await openAllocation(page);
  const total = await rows(page).count();
  await page.getByTestId('alloc-index').fill('no-such-index-anywhere');
  await expect(page.getByTestId('alloc-empty')).toContainText('No shard matches the filters.');
  await page.getByTestId('alloc-index').fill('');
  await expect.poll(() => rows(page).count()).toBe(total);
});

test('any single shard can be picked and explained', async ({ page }) => {
  await openAllocation(page);
  const name = (await rows(page).first().locator('th .mono').innerText()).trim();
  await page.getByTestId('alloc-pick-index').fill(name);
  await page.getByTestId('alloc-pick-shard').fill('0');
  await page.getByTestId('alloc-pick-go').click();
  await expect(page.getByTestId('alloc-picked')).toContainText(name);
  await page.getByTestId('alloc-pick-clear').click();
  await expect(page.getByTestId('alloc-picked')).toHaveCount(0);
});

test('the rows are cards on a narrow screen and nothing scrolls sideways', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 800 });
  await openAllocation(page);
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(1);
  await expect(page.locator('[data-testid="alloc-table"] thead')).not.toBeInViewport();
});
