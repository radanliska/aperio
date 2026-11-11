import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The ILM screen (backlog item 23) on the mock with 300 indices of which 60 have a policy (five of
 * them with a failed step) and a stop that stays STOPPING for 1.5 s: the status bar and the stop
 * confirmation, the policy table with phase chips and usage counts, the JSON editor that blocks saving
 * while the text is invalid, creating, editing, and cloning a policy, the delete warning for a policy in
 * use, the table of indices with its filters, a failed index with Retry, the move dialog with the
 * current step prefilled and the review, assigning and removing a policy, the ILM section of the index
 * detail, light and dark, and a 400 px window. Elements are found by role and data-testid. Needs the mock
 * flags `--ilm-managed 60 --ilm-stop-delay-ms 1500` (the group in scripts/e2e.sh).
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;
const dialog = (page: Page) => page.getByTestId('confirm-dialog');
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });

async function openIlm(page: Page, tab: 'policies' | 'indices' = 'policies', signedIn = false): Promise<void> {
  if (!signedIn) await login(page);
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

type Row = { index: string; managed: boolean; policy: string | null; phase: string | null; action: string | null; step: string | null; failed: boolean; failed_step: string | null; reason: string | null };

async function table(page: Page, query: string): Promise<Row[]> {
  const res = await page.request.get(api(`ilm/indices?limit=500&${query}`));
  expect(res.ok()).toBe(true);
  return (await res.json()).rows;
}

/** Replaces the whole text of a CodeMirror editor (paste-like, so nothing auto-closes). */
async function setEditor(page: Page, testid: string, text: string): Promise<void> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  await editor.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

/** Filters the index table to one index and opens its drawer. */
async function openDrawer(page: Page, name: string): Promise<void> {
  await page.getByTestId('ilm-index-unmanaged').check();
  await page.getByTestId('ilm-index-search').fill(name);
  const button = page.getByTestId('ilm-index-open').filter({ hasText: new RegExp(`^${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`) });
  await expect(button).toBeVisible();
  await button.click();
  await expect(page.getByTestId('ilm-drawer')).toBeVisible();
  await expect(page.getByTestId('ilm-drawer')).toContainText(name);
}

async function review(page: Page): Promise<{ request: string; body: unknown }> {
  await expect(dialog(page)).toBeVisible();
  await expect(page.getByTestId('confirm-cancel')).toBeFocused();
  const request = (await page.getByTestId('ilm-review-request').innerText()).trim();
  const json = page.getByTestId('ilm-review-json');
  const body = (await json.count()) > 0 ? JSON.parse(await json.locator('.cm-content').innerText()) : null;
  return { request, body };
}

test('the status bar shows the mode and stopping asks for a confirmation that says what it means', async ({ page }) => {
  await openIlm(page);
  const mode = page.getByTestId('ilm-mode');
  await expect(mode).toHaveText(/RUNNING/);
  await expect(page.getByTestId('ilm-start')).toBeDisabled();
  await expect(page.getByTestId('ilm-stop')).toBeEnabled();
  // The confirmation: what stopping does, the exact request, focus on Cancel.
  await page.getByTestId('ilm-stop').click();
  const { request } = await review(page);
  expect(request).toBe('POST /_ilm/stop');
  await expect(page.getByTestId('ilm-review-what')).toContainText('no index moves to its next phase');
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(mode).toHaveText(/RUNNING/);
  // Escape cancels too.
  await page.getByTestId('ilm-stop').click();
  await expect(dialog(page)).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog(page)).toHaveCount(0);
  // Stop for real: STOPPING for a moment, then STOPPED, then Start.
  await page.getByTestId('ilm-stop').click();
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(mode).toHaveText(/STOPPING|STOPPED/);
  await expect(mode).toHaveText(/STOPPED/, { timeout: 8000 });
  await expect(mode).toHaveAttribute('data-mode', 'STOPPED');
  await expect(page.getByTestId('ilm-stop')).toBeDisabled();
  await page.getByTestId('ilm-start').click();
  expect((await review(page)).request).toBe('POST /_ilm/start');
  await page.getByTestId('confirm-ok').click();
  await expect(mode).toHaveText(/RUNNING/);
});

test('the policy table shows phase chips and usage, and is searched and sorted on the server', async ({ page }) => {
  await openIlm(page);
  await expect(rows(page).first()).toBeVisible();
  const row = rows(page).filter({ hasText: 'ap-hot-warm-delete' });
  await expect(row.getByTestId('ilm-phase-chip')).toHaveText(['hot', 'warm 7d', 'delete 30d']);
  // The counts are in the Usage view; the Retention view (the default) has no usage columns.
  await expect(row.getByTestId('ilm-in-use-indices')).toHaveCount(0);
  await page.getByTestId('ilm-policy-view-switch').locator('label', { hasText: 'Usage' }).click();
  await expect(row.getByTestId('ilm-in-use-indices')).toHaveText('15');
  await expect(row.getByTestId('ilm-in-use-streams')).toHaveText('2');
  await expect(row.getByTestId('ilm-in-use-templates')).toHaveText('1');
  await page.getByTestId('ilm-policy-search').fill('ap-c*');
  await expect(page.getByTestId('ilm-policy-count')).toHaveText(/^1 of \d+ policies$/);
  await expect(rows(page)).toHaveCount(1);
  await page.getByTestId('ilm-policy-search').fill('zzz-none');
  await expect(page.getByText('No policy matches the filter.')).toBeVisible();
  await page.getByTestId('ilm-policy-search').fill('');
  const indices = page.getByRole('columnheader', { name: /^Indices/ });
  await indices.getByRole('button').click();
  await indices.getByRole('button').click();
  await expect(indices).toHaveAttribute('aria-sort', 'descending');
  await expect(rows(page).first()).toContainText('ap-');
  const counts = await rows(page).getByTestId('ilm-in-use-indices').allInnerTexts();
  const numbers = counts.map(Number);
  expect([...numbers].sort((a, b) => b - a)).toEqual(numbers);
});

test('a policy opens read-only with its JSON and a structured phase view', async ({ page }) => {
  await openIlm(page);
  await page.getByTestId('ilm-policy-open').filter({ hasText: 'ap-hot-warm-delete' }).click();
  await expect(dialog(page)).toBeVisible();
  // The editor shows only its first lines; the phases are in run order in the text and in the structured view.
  await expect(page.getByTestId('ilm-policy-json').locator('.cm-content')).toContainText('"phases"');
  await expect(page.getByTestId('ilm-phase-view').locator('.phase strong')).toHaveText(['hot', 'warm', 'delete']);
  await expect(page.getByTestId('ilm-phase-warm')).toContainText('starts at 7d');
  await expect(page.getByTestId('ilm-phase-hot')).toContainText('rollover');
  await expect(page.getByTestId('ilm-phase-hot')).toContainText('max_age 7d');
  // Read-only: no review button, only Close.
  await expect(page.getByTestId('confirm-ok')).toHaveCount(0);
  await expect(page.getByTestId('confirm-cancel')).toHaveText('Close');
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
});

test('invalid JSON blocks saving while typing and a starter fills the editor', async ({ page }) => {
  await openIlm(page);
  await page.getByTestId('ilm-policy-new').click();
  await expect(dialog(page)).toBeVisible();
  const review = page.getByTestId('confirm-ok');
  await expect(review).toBeDisabled(); // no name yet
  await page.getByTestId('ilm-policy-name').fill('ap-e2e-new');
  await expect(review).toBeEnabled();
  // Broken text: the error names the place and saving is blocked at once.
  await setEditor(page, 'ilm-policy-json', '{"policy": {"phases": {"hot": ');
  await expect(page.getByTestId('ilm-policy-json-status')).toContainText(/Line 1, column \d+/);
  await expect(review).toBeDisabled();
  // Valid JSON of the wrong shape is refused with a sentence.
  await setEditor(page, 'ilm-policy-json', '{"policy": {}}');
  await expect(page.getByTestId('ilm-policy-shape')).toContainText('"phases"');
  await expect(review).toBeDisabled();
  await setEditor(page, 'ilm-policy-json', '{"phases": {}}');
  await expect(page.getByTestId('ilm-policy-shape')).toContainText('"phases": {...}');
  // A bad name.
  await page.getByTestId('ilm-policy-name').fill('bad name');
  await expect(page.getByTestId('ilm-policy-name-problem')).toBeVisible();
  await page.getByTestId('ilm-policy-name').fill('ap-e2e-new');
  // A starter replaces the text and makes it valid again.
  await page.getByTestId('ilm-starter-hot-warm-delete').click();
  await expect(page.getByTestId('ilm-policy-json-status')).toContainText('Valid JSON');
  await expect(review).toBeEnabled();
  await expect(page.getByTestId('ilm-phase-delete')).toContainText('starts at 30d');
  await page.getByTestId('ilm-starter-days').fill('9');
  await page.getByTestId('ilm-starter-delete-after').click();
  await expect(page.getByTestId('ilm-phase-delete')).toContainText('starts at 9d');
  await expect(page.getByTestId('ilm-phase-hot')).toHaveCount(0);
  await page.getByTestId('confirm-cancel').click();
});

test('a policy is created, edited, and cloned through the review', async ({ page }) => {
  await openIlm(page);
  await page.getByTestId('ilm-policy-new').click();
  await page.getByTestId('ilm-policy-name').fill('ap-e2e-created');
  await page.getByTestId('ilm-starter-rollover-only').click();
  await page.getByTestId('confirm-ok').click(); // Review changes
  const first = await review(page);
  expect(first.request).toBe('PUT /_ilm/policy/ap-e2e-created');
  expect(Object.keys((first.body as { policy: { phases: object } }).policy.phases)).toEqual(['hot']);
  await page.getByTestId('confirm-ok').click(); // Save policy
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('ilm-notice')).toBeVisible();
  await page.getByTestId('ilm-policy-search').fill('ap-e2e-created');
  const row = rows(page).filter({ hasText: 'ap-e2e-created' });
  await expect(row).toHaveCount(1);
  await expect(row.getByTestId('ilm-phase-chip')).toHaveText(['hot']);
  await expect(row.locator('[role="cell"]').nth(1)).toHaveText('1');
  // Edit: a delete phase, the version goes to 2.
  await row.getByTestId('ilm-policy-edit-row').click();
  await expect(page.getByTestId('ilm-policy-json')).toBeVisible();
  await setEditor(page, 'ilm-policy-json', '{"policy": {"phases": {"hot": {"actions": {}}, "delete": {"min_age": "5d", "actions": {"delete": {}}}}}}');
  await expect(page.getByTestId('ilm-phase-delete')).toContainText('starts at 5d');
  await page.getByTestId('confirm-ok').click();
  await review(page);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(row.getByTestId('ilm-phase-chip')).toHaveText(['hot', 'delete 5d']);
  await expect(row.locator('[role="cell"]').nth(1)).toHaveText('2');
  // Clone: the name is suggested, the body is the policy's.
  await row.getByTestId('ilm-policy-clone-row').click();
  await expect(page.getByTestId('ilm-policy-name')).toHaveValue('ap-e2e-created-copy');
  await expect(page.getByTestId('ilm-phase-delete')).toContainText('starts at 5d');
  await page.getByTestId('confirm-ok').click();
  expect((await review(page)).request).toBe('PUT /_ilm/policy/ap-e2e-created-copy');
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
});

test('deleting a policy that is in use warns first and shows the refusal of Elasticsearch', async ({ page }) => {
  await openIlm(page);
  const used = rows(page).filter({ hasText: 'ap-hot-warm-delete' });
  await used.getByTestId('ilm-policy-delete').click();
  await review(page);
  await expect(page.getByTestId('ilm-review-inuse')).toContainText('15 indices, 2 data streams, 1 template');
  await expect(page.getByTestId('ilm-review-request')).toHaveText('DELETE /_ilm/policy/ap-hot-warm-delete');
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page).getByRole('alert')).toContainText('Cannot delete policy [ap-hot-warm-delete]. It is in use by one or more indices');
  await page.getByTestId('confirm-cancel').click();
  await expect(rows(page).filter({ hasText: 'ap-hot-warm-delete' })).toHaveCount(1);
  // An unused policy goes without a warning.
  await rows(page).filter({ hasText: 'ap-unused' }).getByTestId('ilm-policy-delete').click();
  await review(page);
  await expect(page.getByTestId('ilm-review-inuse')).toHaveCount(0);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(rows(page).filter({ hasText: 'ap-unused' })).toHaveCount(0);
});

test('the index table lists managed indices and its filters narrow it on the server', async ({ page }) => {
  await openIlm(page, 'indices');
  await expect(page.getByTestId('ilm-index-count')).toHaveText('60 indices');
  await expect(rows(page).first()).toBeVisible();
  // Only errors.
  await page.getByTestId('ilm-index-errors').check();
  await expect(page.getByTestId('ilm-index-count')).toHaveText(/^5 indices$/);
  await expect(rows(page).getByTestId('ilm-failed')).toHaveCount(5);
  await expect(rows(page).first().getByTestId('ilm-cell-reason')).not.toHaveText('');
  await page.getByTestId('ilm-index-errors').uncheck();
  // Phase and policy.
  await page.getByTestId('ilm-index-phase').selectOption('delete');
  await expect(page.getByTestId('ilm-index-count')).toHaveText(/ of 60 indices$/);
  expect(new Set(await rows(page).getByTestId('ilm-cell-phase').allInnerTexts())).toEqual(new Set(['delete']));
  await page.getByTestId('ilm-index-phase').selectOption('');
  await page.getByTestId('ilm-index-policy-input').fill('ap-cold');
  await page.getByTestId('ilm-index-policy-option').filter({ hasText: /^\s*ap-cold-tier\s*$/ }).click();
  await expect(page.getByTestId('ilm-index-count')).toHaveText('15 of 60 indices');
  await page.getByTestId('ilm-index-reset').click();
  await expect(page.getByTestId('ilm-index-count')).toHaveText('60 indices');
  // Include unmanaged: all matching indices, with a name filter.
  await page.getByTestId('ilm-index-search').fill('logs-');
  await page.getByTestId('ilm-index-unmanaged').check();
  await expect(page.getByTestId('ilm-index-count')).toHaveText(/\d+ (of \d+ )?indices/);
  await expect(page.getByText('no policy').first()).toBeVisible();
  // Sorting by the step header.
  await page.getByTestId('ilm-index-reset').click();
  const step = page.getByRole('columnheader', { name: /^Step/ });
  await step.getByRole('button').click();
  await expect(step).toHaveAttribute('aria-sort', 'ascending');
  await page.getByTestId('ilm-index-search').fill('zzzz-none');
  await expect(page.getByText('No index matches the filters.')).toBeVisible();
});

test('a failed index shows its reason and Retry runs the step again after a review', async ({ page }) => {
  await login(page);
  const failed = (await table(page, 'only_errors=true'))[0];
  expect(failed).toBeTruthy();
  await openIlm(page, 'indices', true);
  await page.getByTestId('ilm-index-errors').check();
  await openDrawerFromRow(page, failed!.index);
  const drawer = page.getByTestId('ilm-drawer');
  await expect(drawer.getByTestId('ilm-drawer-failed')).toBeVisible();
  await expect(drawer.getByTestId('ilm-drawer-step')).toHaveText('ERROR');
  await expect(drawer.getByTestId('ilm-drawer-reason')).not.toHaveText('');
  const retry = drawer.getByTestId('ilm-act-retry');
  await expect(retry).toBeEnabled();
  await retry.click();
  const r = await review(page);
  expect(r.request).toBe(`POST /${failed!.index}/_ilm/retry`);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(drawer.getByTestId('ilm-drawer-failed')).toHaveCount(0);
  await expect(retry).toBeDisabled();
  expect((await table(page, `q=${failed!.index}`))[0]?.failed).toBe(false);
});

async function openDrawerFromRow(page: Page, name: string): Promise<void> {
  const button = page.getByTestId('ilm-index-open').filter({ hasText: new RegExp(`^${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`) });
  await expect(button).toBeVisible();
  await button.click();
  await expect(page.getByTestId('ilm-drawer')).toContainText(name);
}

test('move to a step starts from the current step, explains the risks, and shows the exact request', async ({ page }) => {
  await login(page);
  const candidates = await table(page, 'policy=ap-hot-warm-delete');
  const target = candidates.find((r) => !r.failed && r.phase === 'hot');
  expect(target, 'a healthy index of ap-hot-warm-delete in the hot phase').toBeTruthy();
  const name = target!.index;
  await openIlm(page, 'indices', true);
  await openDrawer(page, name);
  const drawer = page.getByTestId('ilm-drawer');
  await expect(drawer.getByTestId('ilm-act-retry')).toBeDisabled();
  await drawer.getByTestId('ilm-act-move').click();
  await expect(page.getByTestId('ilm-move-dialog')).toBeVisible();
  await expect(page.getByTestId('ilm-move-risk')).toContainText('skips everything between');
  await expect(page.getByTestId('ilm-move-current-phase')).toHaveValue('hot');
  await expect(page.getByTestId('ilm-move-current-action')).toHaveValue(target!.action!);
  await expect(page.getByTestId('ilm-move-current-name')).toHaveValue(target!.step!);
  const next = page.getByTestId('confirm-ok');
  await expect(next).toBeDisabled();
  // A step name without an action is refused here.
  await page.getByTestId('ilm-move-phase').selectOption('delete');
  await page.getByTestId('ilm-move-name').fill('delete');
  await expect(page.getByTestId('ilm-move-problem')).toContainText('needs an action');
  await expect(next).toBeDisabled();
  await page.getByTestId('ilm-move-name').fill('');
  await expect(next).toBeEnabled();
  await next.click();
  const r = await review(page);
  expect(r.request).toBe(`POST /_ilm/move/${name}`);
  expect(r.body).toEqual({
    current_step: { phase: 'hot', action: target!.action, name: target!.step },
    next_step: { phase: 'delete' },
  });
  // Cancel leaves the index where it is; sending moves it.
  await page.getByTestId('confirm-cancel').click();
  expect((await table(page, `q=${name}`))[0]?.phase).toBe('hot');
  await drawer.getByTestId('ilm-act-move').click();
  await page.getByTestId('ilm-move-phase').selectOption('delete');
  await page.getByTestId('confirm-ok').click();
  await review(page);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(drawer.getByTestId('ilm-drawer-phase')).toHaveText('delete');
  expect((await table(page, `q=${name}`))[0]?.phase).toBe('delete');
});

test('a policy is assigned to an unmanaged index and removed again', async ({ page }) => {
  await login(page);
  const free = (await table(page, 'only_managed=false&q=logs-')).find((r) => !r.managed);
  expect(free, 'an unmanaged index').toBeTruthy();
  const name = free!.index;
  await openIlm(page, 'indices', true);
  await openDrawer(page, name);
  const drawer = page.getByTestId('ilm-drawer');
  await expect(drawer.getByTestId('ilm-drawer-unmanaged')).toBeVisible();
  await expect(drawer.getByTestId('ilm-act-remove')).toBeDisabled();
  await expect(drawer.getByTestId('ilm-act-move')).toBeDisabled();
  await drawer.getByTestId('ilm-act-assign').click();
  await expect(page.getByTestId('ilm-assign-dialog')).toBeVisible();
  const ok = page.getByTestId('confirm-ok');
  await expect(ok).toBeDisabled();
  await page.getByTestId('ilm-assign-policy-input').fill('ap-roll');
  await page.getByTestId('ilm-assign-policy-option').filter({ hasText: /^\s*ap-rollover-only\s*$/ }).click();
  await page.getByTestId('ilm-assign-alias').fill('ap-write');
  await ok.click();
  const r = await review(page);
  expect(r.request).toBe(`PUT /${name}/_settings`);
  expect(r.body).toEqual({ 'index.lifecycle.name': 'ap-rollover-only', 'index.lifecycle.rollover_alias': 'ap-write' });
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(drawer.getByTestId('ilm-drawer-facts')).toContainText('ap-rollover-only');
  await expect(drawer.getByTestId('ilm-drawer-phase')).toHaveText('new');
  expect((await table(page, `q=${name}`))[0]?.policy).toBe('ap-rollover-only');
  // Remove: a danger review that says what happens.
  await drawer.getByTestId('ilm-act-remove').click();
  await review(page);
  await expect(page.getByTestId('ilm-review-what')).toContainText('no longer managed');
  expect((await page.getByTestId('ilm-review-request').innerText()).trim()).toBe(`POST /${name}/_ilm/remove`);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(drawer.getByTestId('ilm-drawer-unmanaged')).toBeVisible();
  expect((await table(page, `only_managed=false&q=${name}`))[0]?.managed).toBe(false);
});

test('an error from Elasticsearch is shown word for word inside the review', async ({ page }) => {
  await login(page);
  const failed = (await table(page, 'policy=ap-cold-tier')).find((r) => !r.failed);
  expect(failed).toBeTruthy();
  await openIlm(page, 'indices', true);
  await openDrawer(page, failed!.index);
  // The phase of the policy does not exist: Elasticsearch refuses the move.
  const drawer = page.getByTestId('ilm-drawer');
  await drawer.getByTestId('ilm-act-move').click();
  await page.getByTestId('ilm-move-phase').selectOption('warm');
  await page.getByTestId('confirm-ok').click();
  await review(page);
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page).getByRole('alert')).toContainText('unable to determine concrete step key from target next step key');
  await page.getByTestId('confirm-cancel').click();
});

test('the index detail has an ILM section with a link to the screen', async ({ page }) => {
  await login(page);
  const managed = (await table(page, 'policy=ap-rollover-only'))[0]!;
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(managed.index)}`);
  await page.getByRole('tab', { name: 'ILM' }).click();
  await expect(page.getByTestId('index-ilm-policy')).toHaveText('ap-rollover-only');
  await expect(page.getByTestId('index-ilm-phase')).not.toHaveText('');
  await page.getByTestId('index-ilm-link').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ilm/indices%3A`));
  await expect(page.getByTestId('ilm-drawer')).toContainText(managed.index);
  // An unmanaged index says so.
  const free = (await table(page, 'only_managed=false&q=logs-')).find((r) => !r.managed)!;
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(free.index)}`);
  await page.getByRole('tab', { name: 'ILM' }).click();
  await expect(page.getByTestId('index-ilm-unmanaged')).toBeVisible();
});

test('keyboard: Escape closes the drawer and the dialogs, focus returns', async ({ page }) => {
  await login(page);
  const any = (await table(page, ''))[0]!;
  await openIlm(page, 'indices', true);
  await openDrawerFromRow(page, any.index);
  await page.getByTestId('ilm-act-assign').focus();
  await page.keyboard.press('Enter');
  await expect(dialog(page)).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('ilm-act-assign')).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('ilm-drawer')).toHaveCount(0);
});

test('light and dark themes and a narrow window fit', async ({ page }) => {
  await openIlm(page);
  const lum = (rgb: string) => {
    const [r, g, b] = rgb.match(/\d+/g)!.map(Number) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const bg = () => page.getByTestId('ilm-status-bar').evaluate((el) => getComputedStyle(el).backgroundColor);
  await page.emulateMedia({ colorScheme: 'light' });
  await expect.poll(async () => lum(await bg())).toBeGreaterThan(200);
  await expect(page.getByTestId('ilm-mode')).toBeVisible();
  await page.screenshot({ path: 'e2e/screenshots/ilm-light.png' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await expect.poll(async () => lum(await bg())).toBeLessThan(80);
  await page.screenshot({ path: 'e2e/screenshots/ilm-dark.png' });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 400, height: 800 });
    for (const id of ['ilm-status-bar', 'ilm-policies-toolbar']) {
      const fit = await page.getByTestId(id).evaluate((root) => {
        const wide: string[] = [];
        for (const el of root.querySelectorAll('*')) {
          const b = el.getBoundingClientRect();
          if (b.width > 0 && b.right > window.innerWidth + 1) wide.push(`${el.tagName.toLowerCase()} ${Math.round(b.right)}`);
        }
        return wide;
      });
      expect(fit, `${id} reaches past the window at 400 px (${scheme})`).toEqual([]);
    }
    await page.getByTestId('ilm-policy-new').click();
    const fit = await dialog(page).evaluate((root) => {
      const wide: string[] = [];
      for (const el of root.querySelectorAll('*')) {
        const b = el.getBoundingClientRect();
        if (b.width > 0 && b.right > window.innerWidth + 1) wide.push(`${el.tagName.toLowerCase()} ${Math.round(b.right)}`);
      }
      return wide;
    });
    expect(fit, `the policy dialog reaches past the window at 400 px (${scheme})`).toEqual([]);
    await page.screenshot({ path: `e2e/screenshots/ilm-narrow-${scheme}.png` });
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toHaveCount(0);
    await page.setViewportSize({ width: 1440, height: 900 });
  }
});
