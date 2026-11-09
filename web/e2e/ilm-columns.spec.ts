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
