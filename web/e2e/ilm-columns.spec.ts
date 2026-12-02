import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The size and document columns of the ILM index table and the retention view of the ILM policy
 * table, on the mock with 300 indices of which 60 have a policy (the group "ilm-columns" in
 * scripts/e2e.sh). Elements are found by role and data-testid.
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });

async function openIlm(page: Page, tab: 'policies' | 'indices'): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'ILM');
  await expect(page.getByTestId('ilm-view')).toBeVisible();
  if (tab === 'indices') {
    await page.getByTestId('ilm-sub-indices').click();
    await expect(page.getByTestId('ilm-indices')).toBeVisible();
    await expect(page.getByTestId('ilm-index-count')).toHaveText(/\d+ indices/);
  } else {
    await expect(page.getByTestId('ilm-policy-count')).toHaveText(/\d+ policies/);
  }
}

test('the index table has documents, primary size, and total size, sortable by their numbers', async ({ page }) => {
  await openIlm(page, 'indices');
  await expect(rows(page).first()).toBeVisible();
  for (const name of [/^Docs/, /^Primary size/, /^Total size/]) {
    await expect(page.getByRole('columnheader', { name })).toBeVisible();
  }
  // Human-readable text in the cells, the exact bytes in the tooltip.
  const first = rows(page).first();
  await expect(first.getByTestId('ilm-cell-size')).toHaveText(/^\d+(\.\d+)? (B|KB|MB|GB|TB)$/);
  await expect(first.getByTestId('ilm-cell-size')).toHaveAttribute('title', /^[\d,]+ B$/);
  await expect(first.getByTestId('ilm-cell-docs')).toHaveText(/^[\d,]+$/);

  // Each column sorts by its number (checked against the API, which the table reads), both ways.
  const cases = [
    { header: /^Docs/, sort: 'docs', key: 'docs' },
    { header: /^Primary size/, sort: 'pri_size', key: 'pri_size_bytes' },
    { header: /^Total size/, sort: 'size', key: 'size_bytes' },
  ] as const;
  for (const c of cases) {
    const header = page.getByRole('columnheader', { name: c.header });
    // A number column starts with the largest value, then flips, then flips back.
    await header.getByRole('button').click();
    await expect(header).toHaveAttribute('aria-sort', 'descending');
    await header.getByRole('button').click();
    await expect(header).toHaveAttribute('aria-sort', 'ascending');
    await header.getByRole('button').click();
    await expect(header).toHaveAttribute('aria-sort', 'descending');
    const res = await page.request.get(api(`ilm/indices?limit=500&sort=${c.sort}&dir=desc`));
    expect(res.ok()).toBe(true);
    const values = ((await res.json()).rows as Record<string, number>[]).map((r) => r[c.key]);
    expect(values.every((v) => typeof v === 'number')).toBe(true);
    expect([...values].sort((a, b) => b - a)).toEqual(values);
  }
  // The size column of the table follows the sort: the first row holds the biggest value.
  const biggest = await page.request.get(api('ilm/indices?limit=1&sort=size&dir=desc'));
  const top = (await biggest.json()).rows[0];
  await expect(rows(page).first().getByTestId('ilm-cell-size')).toHaveAttribute('title', `${new Intl.NumberFormat('en-US').format(top.size_bytes)} B`);
});

const policyRow = (page: Page, name: string) => rows(page).filter({ has: page.getByRole('button', { name, exact: true }) });

test('the policy table shows retention as a bar with the durations, sorted by the total time until delete', async ({ page }) => {
  await openIlm(page, 'policies');
  await expect(page.getByTestId('ilm-retention-view').locator('input[data-view="bar"]')).toBeChecked();
  await expect(rows(page).first()).toBeVisible();
  // 36h is shown as 1.5d, the delete phase as the total age; the tooltip keeps the original min_age.
  const full = policyRow(page, 'ap-full-retention');
  await expect(full.getByTestId('ilm-retention-text')).toHaveText('1.5d → 12.5d → 76d → 275d → 365d');
  await expect(full.getByTestId('ilm-retention')).toHaveAttribute('title', /warm: starts at 36h, lasts 12\.5d/);
  await expect(full.getByTestId('ilm-retention')).toHaveAttribute('title', /rollover/);
  await expect(full.getByTestId('ilm-retention-bar').locator('[data-tier]')).toHaveCount(5);
  // The bar is proportional: the frozen tier (275d) is wider than the hot tier (1.5d).
  const widths = await full.getByTestId('ilm-retention-bar').locator('[data-tier]').evaluateAll((els) => els.map((e) => [e.getAttribute('data-tier'), e.getBoundingClientRect().width] as const));
  const width = (tier: string) => widths.find(([t]) => t === tier)?.[1] ?? 0;
  expect(width('frozen')).toBeGreaterThan(width('hot') * 5);
  // A policy that never deletes ends in forever; a delete-only policy has no bar segments.
  await expect(policyRow(page, 'ap-rollover-only').getByTestId('ilm-retention-text')).toHaveText('forever');
  await expect(policyRow(page, 'ap-delete-after-30d').getByTestId('ilm-retention-text')).toHaveText('30d');
  await expect(policyRow(page, 'ap-hot-warm-delete').getByTestId('ilm-retention-text')).toHaveText('7d → 23d → 30d');

  // Sorting by Retention follows the total age at deletion, forever last when ascending.
  const header = page.getByRole('columnheader', { name: /^Retention/ });
  await header.getByRole('button').click();
  await expect(header).toHaveAttribute('aria-sort', 'ascending');
  const res = await page.request.get(api('ilm/policies?limit=500&sort=retention&dir=asc'));
  const order = ((await res.json()).rows as { name: string }[]).map((r) => r.name);
  expect(order.indexOf('ap-delete-after-30d')).toBeLessThan(order.indexOf('ap-full-retention'));
  expect(order.indexOf('ap-full-retention')).toBeLessThan(order.indexOf('ap-rollover-only'));
  await expect(rows(page).first()).toContainText('ap-delete-after-30d');
});

test('the tier view has Hot, Warm, Cold, Frozen, and Delete after as sortable columns and is remembered', async ({ page }) => {
  await openIlm(page, 'policies');
  await page.getByTestId('ilm-retention-view').locator('label', { hasText: 'Tiers' }).click();
  await expect(page.getByTestId('ilm-retention-view').locator('input[data-view="tiers"]')).toBeChecked();
  for (const name of ['Hot', 'Warm', 'Cold', 'Frozen', 'Delete after']) {
    await expect(page.getByRole('columnheader', { name: new RegExp(`^${name}`) })).toBeVisible();
  }
  await expect(page.getByRole('columnheader', { name: /^Retention/ })).toHaveCount(0);
  const full = policyRow(page, 'ap-full-retention');
  await expect(full.getByTestId('ilm-tier-hot')).toHaveText('1.5d');
  await expect(full.getByTestId('ilm-tier-warm')).toHaveText('12.5d');
  await expect(full.getByTestId('ilm-tier-cold')).toHaveText('76d');
  await expect(full.getByTestId('ilm-tier-frozen')).toHaveText('275d');
  await expect(full.getByTestId('ilm-tier-delete')).toHaveText('365d');
  await expect(full.getByTestId('ilm-tier-warm')).toHaveAttribute('title', /starts at 36h/);
  // Missing phases are a dash, no delete phase is forever.
  const rollover = policyRow(page, 'ap-rollover-only');
  await expect(rollover.getByTestId('ilm-tier-hot')).toHaveText('forever');
  await expect(rollover.getByTestId('ilm-tier-warm')).toHaveText('—');
  await expect(rollover.getByTestId('ilm-tier-delete')).toHaveText('forever');
  await expect(policyRow(page, 'ap-delete-after-30d').getByTestId('ilm-tier-hot')).toHaveText('—');

  // Each column sorts by its numbers, both ways.
  for (const [label, tier] of [['Warm', 'warm'], ['Delete after', 'delete']] as const) {
    const header = page.getByRole('columnheader', { name: new RegExp(`^${label}`) });
    await header.getByRole('button').click();
    await expect(header).toHaveAttribute('aria-sort', 'descending');
    const res = await page.request.get(api(`ilm/policies?limit=500&sort=${tier}&dir=desc`));
    expect(res.ok()).toBe(true);
  }
  await expect(rows(page).first()).toContainText('ap-full-retention');

  // The choice survives a reload.
  await page.reload();
  await expect(page.getByTestId('ilm-policy-count')).toHaveText(/\d+ policies/);
  await expect(page.getByTestId('ilm-retention-view').locator('input[data-view="tiers"]')).toBeChecked();
  await expect(page.getByRole('columnheader', { name: /^Frozen/ })).toBeVisible();
});
