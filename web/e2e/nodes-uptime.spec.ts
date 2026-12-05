import { expect, test } from '@playwright/test';
import { CLUSTER, login, waitForRows } from './helpers';

/** Nodes tab: the Uptime column of the synthetic 200-node mock: human format, sorted by the server. */
test('uptime column shows 3d 4h style values and sorts on the server', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await waitForRows(page);
  const head = page.getByRole('columnheader', { name: /Uptime/ });
  await expect(head).toBeVisible();
  const cells = page.getByTestId('node-uptime');
  const texts = await cells.allInnerTexts();
  expect(texts.length).toBeGreaterThan(5);
  for (const t of texts) expect(t).toMatch(/^\d+d \d+h$/);
  const ms = async () => (await cells.evaluateAll((els) => els.map((e) => Number(e.getAttribute('data-ms')))));

  await page.getByRole('button', { name: /^Uptime/ }).click();
  await expect(head).toHaveAttribute('aria-sort', 'descending');
  await expect.poll(async () => {
    const v = await ms();
    return v.length > 5 && v.every((x, i) => i === 0 || v[i - 1] >= x);
  }).toBe(true);
  await page.getByRole('button', { name: /^Uptime/ }).click();
  await expect(head).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(async () => {
    const v = await ms();
    return v.length > 5 && v.every((x, i) => i === 0 || v[i - 1] <= x);
  }).toBe(true);
});
