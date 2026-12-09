import { expect, test } from '@playwright/test';
import { cardNames, cards, matrixScroller, matrixState, summaryNumbers, waitMatrix } from './overviewhelpers';

/**
 * The Cerebro-style Overview against a REAL Elasticsearch (the docker dev stack), read-only: it
 * pages, filters, hovers, opens the panel, and opens (never confirms) the delete dialog. Skipped
 * unless APERIO_E2E_REAL_CLUSTER names a predefined cluster of ap-server that points at it;
 * APERIO_E2E_REAL_PREFIX (default `ape2e-`, the fixtures scripts/e2e.sh creates: 20 one-shard
 * indices) narrows the list to a known set. Screenshots: e2e/screenshots/overview-real-<cluster>-*.png
 */
const cluster = process.env['APERIO_E2E_REAL_CLUSTER'];
const prefix = process.env['APERIO_E2E_REAL_PREFIX'] ?? 'ape2e-';
const user = process.env['APERIO_E2E_USER'] ?? 'elastic';
const pass = process.env['APERIO_E2E_PASS'] ?? 'changeme';

test.skip(!cluster, 'APERIO_E2E_REAL_CLUSTER is not set');

test('real ES: the shard matrix shows the real shards, pages, filters, and confirms before deleting', async ({ page }) => {
  await page.goto('./');
  await page.getByLabel('Username').fill(user);
  await page.getByLabel('Password').fill(pass);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).not.toHaveURL(/#\/login/);
  await page.goto(`./#/c/${cluster}/grid`);
  const s0 = await waitMatrix(page);
  expect(s0.matched).toBeGreaterThan(0);
  expect(s0.rows).toBeGreaterThanOrEqual(2); // at least one node plus the Unassigned row
  await expect(page.getByTestId('node-row').locator('.star')).toHaveCount(1); // exactly one node row carries the master star (rows are sorted by name, so the master is not necessarily first)
  await expect(page.locator('[data-sq]').first()).toBeVisible();
  await expect(page.locator('.sq.p.s0').first()).toBeVisible(); // a started primary

  // the first page of the whole cluster, light and dark
  await page.emulateMedia({ colorScheme: 'light' });
  await page.screenshot({ path: `e2e/screenshots/overview-real-${cluster}-light.png` });
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.waitForTimeout(300);
  await page.screenshot({ path: `e2e/screenshots/overview-real-${cluster}-dark.png` });
  await page.emulateMedia({ colorScheme: 'light' });

  // paging across the real index list
  if (s0.matched! > s0.size) {
    const first = await cardNames(page);
    await page.getByTestId('page-next').click();
    await expect.poll(async () => (await summaryNumbers(page)).first).toBe(s0.size + 1);
    await waitMatrix(page);
    expect((await cardNames(page)).some((n) => first.includes(n))).toBe(false);
    await matrixScroller(page).focus();
    await page.keyboard.press('Home');
    await expect.poll(async () => (await summaryNumbers(page)).first).toBe(1);
  }

  // a known set: the fixtures of scripts/e2e.sh (one primary each, no replicas)
  await page.getByTestId('grid-filter').fill(prefix);
  await expect.poll(async () => (await matrixState(page)).matched).toBeLessThan(s0.matched!);
  await waitMatrix(page);
  const names = await cardNames(page);
  expect(names.length).toBeGreaterThan(0);
  expect(names.every((n) => n.startsWith(prefix))).toBe(true);
  await expect(cards(page).first()).toContainText('1 shard, 0 replicas');
  // The Unassigned row is drawn only when the cluster has unassigned shards somewhere; none are on this page.
  const unassignedRow = page.getByTestId('unassigned-row');
  if ((await unassignedRow.count()) > 0) await expect(unassignedRow).toContainText('none on this page');
  const squares = page.locator('[data-sq]');
  expect(await squares.count()).toBe(names.length);

  // hover and click
  await squares.first().hover();
  await expect(page.getByTestId('matrix-tooltip')).toContainText(/Shard 0: primary, started/);
  await squares.first().click();
  const panel = page.getByTestId('shard-panel');
  await expect(panel).toBeVisible();
  await expect(panel.locator('table tbody tr')).toHaveCount(1);
  await panel.getByRole('button', { name: 'Close panel' }).click();

  // the delete action asks first (and is cancelled: nothing is deleted on the real cluster)
  await cards(page).first().getByTestId('index-menu-button').click();
  await page.getByTestId('index-menu').getByRole('menuitem', { name: 'Delete' }).click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toContainText('Delete 1 index');
  await expect(dlg.getByTestId('confirm-ok')).toBeDisabled();
  await dlg.getByTestId('confirm-cancel').click();
  await expect(dlg).toBeHidden();
  expect(await cards(page).count()).toBe(names.length);
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect.poll(async () => (await matrixState(page)).matched).toBe(s0.matched);
});
