import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * Regenerates the additional screenshots used by the landing page (docs/img/*.png, 1440x900) against
 * the mock. Like readme-screenshots.spec.ts it only runs with APERIO_E2E_SCREENSHOTS=1, so a normal
 * e2e run never rewrites the images:
 *
 *   APERIO_E2E_SCREENSHOTS=1 scripts/e2e.sh --only site-screenshots
 *
 * scripts/e2e.sh starts the mock with tiered nodes, ILM-managed indices, and shards that are moving
 * and planned to move. Elements are waited for, never slept on.
 */
test.skip(process.env['APERIO_E2E_SCREENSHOTS'] !== '1', 'set APERIO_E2E_SCREENSHOTS=1 (scripts/e2e.sh --only site-screenshots)');
test.describe.configure({ mode: 'serial' });

const OUT = '../docs/img';
const shot = (page: Page, name: string) => page.screenshot({ path: `${OUT}/${name}.png`, animations: 'disabled' });
const noBanner = (page: Page) => expect(page.getByRole('alert')).toHaveCount(0);

test.beforeEach(async ({ page }) => {
  await login(page);
});

test('relocating: shards moving now and the throttling limits', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('reloc-moving')).toHaveText(/^\d/);
  await expect(page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)').first()).toBeVisible();
  await expect(page.getByTestId('reloc-settings')).toBeVisible();
  await expect(page.getByTestId('reloc-nodes').locator('.card').first()).toBeVisible();
  await expect(page.locator('.body [role="row"] [role="progressbar"]').first()).toBeVisible();
  await page.mouse.move(720, 5);
  await noBanner(page);
  await shot(page, 'relocating');
});

test('ILM: the what-if of the capacity planner', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Capacity planner');
  await expect(page.getByTestId('cap-view-root')).toBeVisible();
  await page.getByTestId('cap-sub-ilm').click();
  await expect(page.getByTestId('cap-ilm-form')).toBeVisible();
  await page.getByTestId('cap-ilm-policy-value').fill('ap-hot-warm-delete');
  await page.getByTestId('cap-ilm-load').click();
  await expect(page.getByTestId('cap-ilm-loaded')).toBeVisible();
  await page.getByTestId('cap-ilm-days-warm').fill('3');
  await page.getByTestId('cap-ilm-remove-delete').check();
  await page.getByTestId('cap-ilm-calc').click();
  await expect(page.getByTestId('cap-ilm-result')).toBeVisible();
  await expect(page.getByTestId('cap-ilm-tier-table').locator('tbody tr')).toHaveCount(5);
  await noBanner(page);
  await shot(page, 'ilm-what-if');
});

test('ILM: policies with their phases and usage', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'ILM');
  await expect(page.getByTestId('ilm-view')).toBeVisible();
  await expect(page.getByTestId('ilm-policy-count')).toHaveText(/\d+ policies/);
  await expect(page.getByTestId('ilm-phase-chip').first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'ilm-policies');
});

test('snapshots: the snapshots of a repository', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Snapshots');
  await expect(page.getByTestId('snapshots-view')).toBeVisible();
  await expect(page.getByTestId('repo-row').first()).toBeVisible();
  await page.getByTestId('sub-list').click();
  await expect(page.getByTestId('snap-panel')).toBeVisible();
  await expect(page.getByTestId('snap-count')).toHaveText(/\d+ snapshots/);
  await expect(page.getByRole('row').filter({ hasText: 'nightly-010' })).toContainText('PARTIAL');
  await noBanner(page);
  await shot(page, 'snapshots');
});

test('node detail', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await expect(page.locator('.count')).toHaveText(/\d+ (of \d+ )?nodes/);
  await page.getByRole('link', { name: 'es-hot-001', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('es-hot-001');
  await noBanner(page);
  await shot(page, 'node-detail');
});

test('data streams', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  await expect(page.getByTestId('ds-view-root')).toBeVisible();
  await expect(page.getByTestId('ds-open').first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'data-streams');
});

test('cluster settings', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Settings');
  await expect(page.getByRole('heading', { name: 'Cluster settings' })).toBeVisible();
  await expect(page.getByTestId('cs-count')).toHaveText(/\d+ of \d{3,} shown/);
  await page.getByTestId('cs-search').fill('cluster.routing.allocation');
  await expect(page.getByTestId('cs-row').first()).toBeVisible();
  await page.getByTestId('cs-search').blur();
  await noBanner(page);
  await shot(page, 'cluster-settings');
});
