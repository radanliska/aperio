import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Numbers sort as numbers: the generic Cat tables detect numbers, sizes, durations, IPs and
 * versions per column, so 10.0.0.2 comes before 10.0.0.10 (a text sort puts 10 before 2). The
 * detail of every kind is covered by the unit tests; this checks the real route end to end.
 */
const ipKey = (ip: string): number => ip.split('.').reduce((acc, part) => acc * 256 + Number(part), 0);

for (const dir of ['asc', 'desc'] as const) {
  test(`the ip column of the nodes table sorts numerically, ${dir}`, async ({ page }) => {
    await login(page);
    const r = await page.request.get(`./api/c/${CLUSTER}/cat/nodes`, { params: { sort: 'ip', dir, limit: 100 } });
    expect(r.status()).toBe(200);
    const w = (await r.json()) as { columns: Array<{ name: string }>; rows: string[][] };
    const col = w.columns.findIndex((c) => c.name === 'ip');
    expect(col).toBeGreaterThanOrEqual(0);
    const keys = w.rows.map((row) => ipKey(row[col] ?? '0.0.0.0'));
    expect(keys.length).toBeGreaterThan(5);
    const sorted = [...keys].sort((a, b) => (dir === 'asc' ? a - b : b - a));
    expect(keys).toEqual(sorted);
  });
}

test('the Cat tab shows the nodes table sorted by a clicked numeric header', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/cat`);
  await page.getByTestId('cat-api').selectOption('nodes');
  await expect(page.getByTestId('cat-count')).toContainText(/rows/);
  const header = page.getByRole('columnheader', { name: /^ip$/i });
  await header.getByRole('button').click();
  await expect(header).toHaveAttribute('aria-sort', /ascending|descending/);
});
