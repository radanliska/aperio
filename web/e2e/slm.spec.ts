import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Policies tab of the Snapshots screen (SLM) on the mock, which starts with three policies:
 * nightly (a failure a day ago), hourly-logs, and weekly-archive (never ran). Covers the status and
 * the statistics, the filter and the sort, creating a policy (the live checks, the cron reading, the
 * review with the exact request, Cancel sends nothing), Execute now, Stop and Start, the retention run,
 * delete, and the empty state. Elements are found by role and data-testid. The tests share one mock and
 * run in order (one worker); the group in scripts/e2e.sh gives the spec its own mock.
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;
const dialog = (page: Page) => page.getByTestId('confirm-dialog');
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });

async function openPolicies(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Snapshots');
  await expect(page.getByTestId('snapshots-view')).toBeVisible();
  await page.getByTestId('sub-policies').click();
  await expect(page.getByTestId('slm-policies')).toBeVisible();
  await expect(page.getByTestId('slm-policy-count')).toHaveText(/\d+ (of \d+ )?polic/);
}

/** Records every request that is not a read, to prove that Cancel sends nothing. */
function writes(page: Page): string[] {
  const seen: string[] = [];
  page.on('request', (r) => {
    if (r.method() !== 'GET' && r.url().includes('/api/c/')) seen.push(`${r.method()} ${new URL(r.url()).pathname}`);
  });
  return seen;
}

async function reviewRequest(page: Page): Promise<string> {
  await expect(dialog(page)).toBeVisible();
  await expect(page.getByTestId('confirm-cancel')).toBeFocused();
  return (await page.getByTestId('slm-review-request').innerText()).trim();
}

test('the tab shows the status, the statistics, and the policies', async ({ page }) => {
  await openPolicies(page);
  await expect(page.getByTestId('slm-mode')).toHaveText(/RUNNING/);
  await expect(page.getByTestId('slm-start')).toBeDisabled();
  await expect(page.getByTestId('slm-stop')).toBeEnabled();
  await expect(page.getByTestId('slm-stat-taken')).toContainText('454');
  await expect(page.getByTestId('slm-policy-count')).toHaveText('3 policies');
  await expect(rows(page)).toHaveCount(3);
  const nightly = rows(page).filter({ hasText: 'nightly' });
  await expect(nightly.getByTestId('slm-schedule')).toContainText('0 30 1 * * ?');
  await expect(nightly.getByTestId('slm-schedule')).toContainText('At 01:30, every day');
  await expect(nightly.getByTestId('slm-retention-text')).toHaveText('30d, 5 to 50 snapshots');
  await expect(nightly.getByTestId('slm-last-failure')).toContainText('repository is read-only');
  await expect(rows(page).filter({ hasText: 'weekly-archive' })).toContainText('never');
});

test('the filter searches every column and every column sorts on the server', async ({ page }) => {
  await openPolicies(page);
  const search = page.getByTestId('slm-policy-search');
  await search.fill('weekly');
  await expect(rows(page)).toHaveCount(1);
  await search.fill('read-only');
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page).first()).toContainText('nightly');
  await search.fill('zzz-nothing');
  await expect(page.getByText('No policy matches the filter.')).toBeVisible();
  await search.fill('');
  await expect(rows(page)).toHaveCount(3);
  for (const field of ['name', 'schedule', 'repository', 'indices', 'last_success', 'last_failure', 'next_run', 'retention', 'taken', 'failed']) {
    const res = await page.request.get(api(`slm/policies?sort=${field}&dir=asc`));
    expect(res.ok(), field).toBe(true);
    expect((await res.json()).rows).toHaveLength(3);
  }
  expect((await page.request.get(api('slm/policies?sort=bogus'))).status()).toBe(400);
  await page.getByRole('columnheader', { name: /Next run/ }).getByRole('button').click();
  await expect(page.getByRole('columnheader', { name: /Next run/ })).toHaveAttribute('aria-sort', /ascending|descending/);
});

test('a new policy is checked while typing and reviewed before anything is sent', async ({ page }) => {
  const seen = writes(page);
  await openPolicies(page);
  await page.getByTestId('slm-policy-new').click();
  const form = page.getByTestId('slm-policy-dialog');
  await expect(form).toBeVisible();
  await expect(page.getByTestId('confirm-ok')).toBeDisabled();
  await form.getByTestId('slm-policy-name').fill('e2e-policy');
  await form.getByTestId('slm-policy-repository').fill('ap-fs');
  await form.getByTestId('slm-policy-schedule').fill('every day');
  await expect(page.getByTestId('slm-policy-schedule-problem')).toBeVisible();
  await expect(page.getByTestId('confirm-ok')).toBeDisabled();
  await page.getByTestId('slm-preset-weekly').click();
  await expect(page.getByTestId('slm-policy-reading')).toContainText('At 03:00, on Sunday');
  await form.getByTestId('slm-policy-indices').fill('logs-*, app');
  await form.getByTestId('slm-policy-expire-after').fill('7d');
  await form.getByTestId('slm-policy-min-count').fill('9');
  await form.getByTestId('slm-policy-max-count').fill('3');
  await expect(page.getByTestId('slm-policy-retention-problem')).toContainText('must not be below');
  await expect(page.getByTestId('confirm-ok')).toBeDisabled();
  await form.getByTestId('slm-policy-max-count').fill('30');
  await page.getByTestId('confirm-ok').click();
  expect(await reviewRequest(page)).toBe('PUT /_slm/policy/e2e-policy');
  const body = JSON.parse(await page.getByTestId('slm-review-json').locator('.cm-content').innerText());
  expect(body).toEqual({
    schedule: '0 0 3 ? * SUN',
    name: '<snap-{now/d}>',
    repository: 'ap-fs',
    config: { indices: ['logs-*', 'app'] },
    retention: { expire_after: '7d', min_count: 9, max_count: 30 },
  });
  // Cancel sends nothing.
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
  expect(seen).toEqual([]);
});

test('create, execute now, and delete go through the review and change the table', async ({ page }) => {
  await openPolicies(page);
  await page.getByTestId('slm-policy-new').click();
  const form = page.getByTestId('slm-policy-dialog');
  await form.getByTestId('slm-policy-name').fill('e2e-policy');
  await form.getByTestId('slm-policy-repository').fill('ap-fs');
  await form.getByTestId('slm-policy-expire-after').fill('7d');
  await page.getByTestId('confirm-ok').click();
  await reviewRequest(page);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('slm-notice')).toContainText('acknowledged');
  await expect(page.getByTestId('slm-policy-count')).toHaveText('4 policies');
  const mine = rows(page).filter({ hasText: 'e2e-policy' });
  await expect(mine.getByTestId('slm-retention-text')).toHaveText('7d');

  // Execute now: the review names the call, the answer names the snapshot.
  await mine.getByTestId('slm-policy-run').click();
  expect(await reviewRequest(page)).toBe('POST /_slm/policy/e2e-policy/_execute');
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('slm-notice')).toContainText('started the snapshot snap-');
  await expect(mine.getByTestId('slm-last-success')).toBeVisible();

  // Edit keeps the stored fields and shows the new request.
  await mine.getByTestId('slm-policy-edit-row').click();
  await expect(page.getByTestId('slm-policy-dialog')).toHaveAttribute('data-mode', 'edit');
  await page.getByTestId('slm-policy-max-count').fill('12');
  await page.getByTestId('confirm-ok').click();
  await reviewRequest(page);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(mine.getByTestId('slm-retention-text')).toHaveText('7d, at most 12 snapshots');

  // Delete: confirmed, the request is shown, then the row is gone.
  await mine.getByTestId('slm-policy-delete').click();
  expect(await reviewRequest(page)).toBe('DELETE /_slm/policy/e2e-policy');
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('slm-policy-count')).toHaveText('3 policies');
});

test('stop and start are confirmed and the retention run says what it deletes', async ({ page }) => {
  await openPolicies(page);
  const mode = page.getByTestId('slm-mode');
  await page.getByTestId('slm-stop').click();
  expect(await reviewRequest(page)).toBe('POST /_slm/stop');
  await expect(page.getByTestId('slm-review-what')).toContainText('no policy takes a snapshot on its schedule');
  await page.getByTestId('confirm-cancel').click();
  await expect(mode).toHaveText(/RUNNING/);
  await page.getByTestId('slm-stop').click();
  await page.getByTestId('confirm-ok').click();
  await expect(mode).toHaveAttribute('data-mode', 'STOPPED');
  await expect(page.getByTestId('slm-stop')).toBeDisabled();
  await page.getByTestId('slm-start').click();
  expect(await reviewRequest(page)).toBe('POST /_slm/start');
  await page.getByTestId('confirm-ok').click();
  await expect(mode).toHaveAttribute('data-mode', 'RUNNING');

  const runs = (await (await page.request.get(api('slm/stats'))).json()).retention_runs as number;
  await page.getByTestId('slm-retention').click();
  expect(await reviewRequest(page)).toBe('POST /_slm/_execute_retention');
  await expect(page.getByTestId('slm-review-what')).toContainText('DELETED');
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect.poll(async () => (await (await page.request.get(api('slm/stats'))).json()).retention_runs).toBe(runs + 1);
});

test('without any policy the table explains what SLM is', async ({ page }) => {
  await openPolicies(page);
  for (const name of ['hourly-logs', 'nightly', 'weekly-archive']) {
    const res = await page.request.delete(api(`slm/policies/${name}`), { headers: { 'X-Requested-With': 'aperio' } });
    expect(res.ok(), name).toBe(true);
  }
  await page.getByTestId('slm-policies-toolbar').getByRole('button', { name: 'Refresh' }).click();
  await expect(page.getByText('SLM takes snapshots on a schedule and deletes old ones by a retention rule')).toBeVisible();
  await expect(page.getByTestId('slm-policy-new')).toBeEnabled();
});

test('a narrow window keeps the table scrollable and the page still', async ({ page }) => {
  await page.setViewportSize({ width: 400, height: 800 });
  await openPolicies(page);
  const [scroll, client] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
  expect(scroll).toBeLessThanOrEqual(client);
});
