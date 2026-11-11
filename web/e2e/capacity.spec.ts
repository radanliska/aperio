import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Capacity planner on the mock (analysis only: nothing in the cluster is changed). The mock
 * is started with tiered nodes and ILM-managed indices, and the data is generated, so the checks
 * look at the shape of the answer (numbers in the cards, rows in the tier table) and not at
 * particular values: a move estimate with a regular expression filter, the inline error of an
 * invalid expression, and the ILM what-if that loads a stored policy and calculates. Elements are
 * found by role and data-testid. The tests share one mock and run in order (one worker).
 */

const POLICY = 'ap-hot-warm-delete';

async function open(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Capacity planner');
  await expect(page.getByTestId('cap-view-root')).toBeVisible();
}

test('the tab says that nothing is changed and Calculate waits for a target tier', async ({ page }) => {
  await open(page);
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/capacity$`));
  await expect(page.getByTestId('cap-note')).toHaveText('Analysis only: nothing is changed in the cluster. The numbers are estimates.');
  await expect(page.getByRole('tab', { name: 'Move between tiers' })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('tab', { name: 'ILM what-if' })).toBeVisible();
  await expect(page.getByTestId('cap-calc')).toBeDisabled();
  await expect(page.getByTestId('cap-reason')).toHaveText('Choose the target tier.');
  // The estimate parameters are collapsed until opened.
  await expect(page.getByTestId('cap-speed')).toBeHidden();
  await page.getByText('Estimate parameters').click();
  await expect(page.getByTestId('cap-speed')).toBeVisible();
  // An empty regular expression blocks the button with a reason.
  await page.getByTestId('cap-to-tier').selectOption('cold');
  await page.getByTestId('cap-names-kind').selectOption('regex');
  await expect(page.getByTestId('cap-calc')).toBeDisabled();
  await expect(page.getByTestId('cap-reason')).toContainText('regular expression');
});

test('a move estimate with a regular expression shows the cards and the tier table', async ({ page }) => {
  await open(page);
  await page.getByTestId('cap-to-tier').selectOption('cold');
  await page.getByTestId('cap-names-kind').selectOption('regex');
  await page.getByTestId('cap-names-value').fill('logs-.*');
  await expect(page.getByTestId('cap-calc')).toBeEnabled();
  await page.getByTestId('cap-calc').click();
  await expect(page.getByTestId('cap-result')).toBeVisible();
  // The warnings name where the disk watermarks come from.
  await expect(page.getByTestId('cap-warnings')).toContainText(/watermarks read from the cluster settings \(low 85%, high 90%, flood stage 95%\)/);
  for (const id of ['cap-card-matched', 'cap-card-moving', 'cap-card-shards', 'cap-card-data', 'cap-card-already', 'cap-card-duration']) {
    await expect(page.getByTestId(id)).toBeVisible();
  }
  await expect(page.getByTestId('cap-card-matched').locator('.v')).toHaveText(/\d/);
  await expect(page.getByTestId('cap-card-shards')).toContainText(/primary.*replica/);
  // The exact size is a tooltip of the data card.
  await expect(page.getByTestId('cap-card-data').locator('[title$=" bytes"]').first()).toBeVisible();
  await expect(page.getByTestId('cap-basis')).toHaveText(/observed|settings|manual|unknown/);
  const tiers = page.getByTestId('cap-tier-table').locator('tbody tr');
  expect(await tiers.count()).toBeGreaterThan(0);
  await expect(tiers.first()).toContainText(/\d/);
  await expect(tiers.first()).toContainText('%');
  await expect(page.getByTestId('cap-sources')).toBeVisible();
  const links = page.getByTestId('cap-index-link');
  if ((await links.count()) > 0) {
    const name = (await links.first().innerText()).trim();
    await links.first().click();
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/`));
    expect(name.length).toBeGreaterThan(0);
  }
});

test('an invalid regular expression shows the server message next to the form', async ({ page }) => {
  await open(page);
  await page.getByTestId('cap-to-tier').selectOption('warm');
  await page.getByTestId('cap-names-kind').selectOption('regex');
  await page.getByTestId('cap-names-value').fill('(');
  await page.getByTestId('cap-calc').click();
  await expect(page.getByTestId('cap-server-error')).toBeVisible();
  await expect(page.getByTestId('cap-server-error')).not.toHaveText('');
  await expect(page.getByTestId('cap-result')).toHaveCount(0);
  // The button is usable again.
  await expect(page.getByTestId('cap-calc')).toBeEnabled();
});

test('the ILM what-if loads a stored policy and calculates', async ({ page }) => {
  await open(page);
  await page.getByTestId('cap-sub-ilm').click();
  await expect(page.getByTestId('cap-ilm-form')).toBeVisible();
  await expect(page.getByTestId('cap-ilm-calc')).toBeDisabled();
  await page.getByTestId('cap-ilm-policy-value').fill(POLICY);
  await page.getByTestId('cap-ilm-load').click();
  await expect(page.getByTestId('cap-ilm-loaded')).toBeVisible();
  // The stored min_age values (7d warm, 30d delete) fill the inputs; phases the policy lacks stay empty.
  await expect(page.getByTestId('cap-ilm-days-warm')).toHaveValue('7');
  await expect(page.getByTestId('cap-ilm-days-delete')).toHaveValue('30');
  await expect(page.getByTestId('cap-ilm-days-cold')).toHaveValue('');
  // Edit: warm after 3 days, no delete phase.
  await page.getByTestId('cap-ilm-days-warm').fill('3');
  await page.getByTestId('cap-ilm-remove-delete').check();
  await expect(page.getByTestId('cap-ilm-days-delete')).toBeDisabled();
  await page.getByTestId('cap-ilm-calc').click();
  await expect(page.getByTestId('cap-ilm-result')).toBeVisible();
  await expect(page.getByTestId('cap-ilm-policies')).toContainText(POLICY);
  await expect(page.getByTestId('cap-ilm-ingest')).toContainText('Daily ingest');
  const rows = page.getByTestId('cap-ilm-tier-table').locator('tbody tr');
  await expect(rows).toHaveCount(5);
  await expect(page.getByTestId('cap-ilm-tier-hot')).toContainText('→');
  await expect(page.getByTestId('cap-ilm-tier-delete')).toBeVisible();
  await expect(page.getByTestId('cap-ilm-kept')).toContainText('Kept in place');
  // The forms are remembered while the tab is open.
  await page.getByTestId('cap-sub-move').click();
  await page.getByTestId('cap-sub-ilm').click();
  await expect(page.getByTestId('cap-ilm-days-warm')).toHaveValue('3');
});

test('the policy switch selects by prefix, takes an ad-hoc policy, and calculates', async ({ page }) => {
  await open(page);
  await page.getByTestId('cap-sub-switch').click();
  await expect(page.getByTestId('cap-sw-form')).toBeVisible();
  // No filter: Calculate waits and says why.
  await expect(page.getByTestId('cap-sw-calc')).toBeDisabled();
  await expect(page.getByTestId('cap-sw-reason')).toContainText('Select indices');
  await page.getByTestId('cap-sw-names-kind').selectOption('prefix');
  await page.getByTestId('cap-sw-names-value').fill('logs-');
  await page.getByTestId('cap-sw-mode-adhoc').check();
  await page.getByTestId('cap-sw-base').fill(POLICY);
  await page.getByTestId('cap-sw-load').click();
  await expect(page.getByTestId('cap-sw-loaded')).toBeVisible();
  await page.getByTestId('cap-sw-calc').click();
  await expect(page.getByTestId('cap-sw-result')).toBeVisible();
  await expect(page.getByTestId('cap-sw-newpolicy')).toContainText('Ad hoc policy');
  await expect(page.getByTestId('cap-sw-cards')).toBeVisible();
  await expect(page.getByTestId('cap-sw-card-selected')).toBeVisible();
  await expect(page.getByTestId('cap-sw-tier-table').locator('tbody tr')).toHaveCount(5);
  await expect(page.getByTestId('cap-sw-tier-delete')).toBeVisible();
});
