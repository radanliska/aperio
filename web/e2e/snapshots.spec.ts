import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Repositories and snapshots screen (backlog item 21) on the mock, which starts with the
 * repository ap-fs (type fs, 14 snapshots nightly-001 to nightly-014: number 4 FAILED, numbers 3
 * and 10 PARTIAL) and ap-s3 (type s3, secret-looking settings, no snapshots). Covers the three
 * sub-tabs, creating (with an error from Elasticsearch shown verbatim), verifying, cleaning up and
 * deleting a repository with confirmations, the snapshot list (search, sort, state filter), the
 * detail drawer, creating a snapshot, a multi-delete that lists the exact names (Cancel sends
 * nothing), the wildcard guard of the server, the restore preview with the warning for an open
 * index, rename and review, the Running tab, light and dark, and a narrow window. Elements are
 * found by role and data-testid. The tests share one mock and run in order (one worker).
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;
const dialog = (page: Page) => page.getByTestId('confirm-dialog');
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });
const rowOf = (page: Page, name: string) => rows(page).filter({ hasText: name });

async function openScreen(page: Page, sub: 'sub-repos' | 'sub-list' | 'sub-running' = 'sub-repos'): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Snapshots');
  await expect(page.getByTestId('snapshots-view')).toBeVisible();
  await page.getByTestId(sub).click();
}

/** Records every request that is not a read, to prove that Cancel sends nothing. */
function writes(page: Page): string[] {
  const seen: string[] = [];
  page.on('request', (r) => {
    if (r.method() !== 'GET' && r.url().includes('/api/c/')) seen.push(`${r.method()} ${new URL(r.url()).pathname}`);
  });
  return seen;
}

async function setEditor(page: Page, testid: string, text: string): Promise<void> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  await editor.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

async function expectCancelFocused(page: Page): Promise<void> {
  await expect(dialog(page).getByRole('button', { name: 'Cancel' })).toBeFocused();
}

async function noHorizontalScroll(page: Page): Promise<void> {
  const [scroll, client] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
  expect(scroll).toBeLessThanOrEqual(client);
}

test('the three sub-tabs show the repositories, the snapshots and the running work', async ({ page }) => {
  await openScreen(page);
  await expect(page.getByTestId('repo-table')).toBeVisible();
  await expect(page.getByTestId('repo-row')).toHaveCount(2);
  await expect(page.getByTestId('repo-count')).toHaveText('2 repositories');
  await expect(page.getByTestId('sub-repos')).toHaveAttribute('aria-current', 'page');
  // A secret of the repository settings is never shown anywhere on the screen.
  const body = await page.locator('body').innerText();
  expect(body).not.toContain('mock-secret-value');
  expect(body).not.toContain('AKIAMOCKACCESSKEY');
  const res = await page.request.get(api('repositories'));
  const text = await res.text();
  expect(text).not.toContain('mock-secret-value');
  expect(text).not.toContain('mock-session-token');
  expect(text).toContain('********');

  await page.getByTestId('sub-list').click();
  await expect(page.getByTestId('snap-panel')).toBeVisible();
  await expect(page.getByTestId('snap-count')).toHaveText('14 snapshots');
  await page.getByTestId('sub-running').click();
  await expect(page.getByTestId('running-panel')).toBeVisible();
  await expect(page.getByTestId('running-no-snapshots')).toBeVisible();
  await expect(page.getByTestId('running-no-restores')).toBeVisible();
});

test('creating a repository shows the review and the error of Elasticsearch verbatim, then succeeds', async ({ page }) => {
  await openScreen(page);
  const sent = writes(page);
  await page.getByTestId('repo-create').click();
  await expect(dialog(page)).toBeVisible();
  await page.getByTestId('repo-form').getByTestId('repo-name').fill('ap-new');
  await page.getByTestId('repo-fs-location').fill('/tmp/not-allowed');
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await expect(page.getByTestId('repo-review-json-line')).toHaveText('PUT /_snapshot/ap-new');
  await expect(page.getByTestId('repo-review-json')).toContainText('/tmp/not-allowed');
  expect(sent).toEqual([]);
  await dialog(page).getByRole('button', { name: 'Create repository' }).click();
  await expect(dialog(page).getByRole('alert')).toContainText("doesn't match any of the locations specified by path.repo");
  // Back to the form, a location that is allowed.
  await page.getByTestId('repo-back').click();
  await page.getByTestId('repo-fs-location').fill('/usr/share/elasticsearch/backups/ap-new');
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await dialog(page).getByRole('button', { name: 'Create repository' }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('repo-notice')).toContainText('Repository ap-new was saved.');
  await expect(page.getByTestId('repo-row')).toHaveCount(3);
});

test('the JSON editor of the repository dialog validates while typing', async ({ page }) => {
  await openScreen(page);
  await page.getByTestId('repo-create').click();
  await page.getByTestId('repo-form').getByTestId('repo-name').fill('ap-json');
  await page.getByTestId('repo-json-toggle').check();
  await setEditor(page, 'repo-json', '{"type": "fs", "settings": {');
  // The editor reports the position of the error while typing; Review stays on the form.
  await expect(page.getByTestId('repo-json').getByText(/Line \d+, column \d+/)).toBeVisible();
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await expect(dialog(page).getByText('The JSON is not valid yet.')).toBeVisible();
  await expect(page.getByTestId('repo-review-json-line')).toHaveCount(0);
  await setEditor(page, 'repo-json', '{"type": "fs", "settings": {"location": "/usr/share/elasticsearch/backups/ap-json"}}');
  await expect(page.getByTestId('repo-json').getByText(/Line \d+, column \d+/)).toHaveCount(0);
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await expect(page.getByTestId('repo-review-json-line')).toHaveText('PUT /_snapshot/ap-json');
  await dialog(page).getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog(page)).toHaveCount(0);
});

test('verify, clean up and delete a repository, with confirmations', async ({ page }) => {
  await openScreen(page);
  const sent = writes(page);
  const row = page.getByTestId('repo-row').filter({ has: page.getByText('ap-new', { exact: true }) });
  await row.getByTestId('repo-verify').click();
  await expect(page.getByTestId('repo-notice')).toContainText('ap-new verified by');

  // Clean-up: Cancel sends nothing, the confirmation starts on Cancel.
  await row.getByTestId('repo-cleanup').click();
  await expectCancelFocused(page);
  await dialog(page).getByRole('button', { name: 'Cancel' }).click();
  expect(sent.filter((s) => s.includes('cleanup'))).toEqual([]);
  await row.getByTestId('repo-cleanup').click();
  await dialog(page).getByRole('button', { name: 'Clean up' }).click();
  await expect(page.getByTestId('repo-notice')).toContainText('Clean-up of ap-new finished');

  // Delete: the review shows the request, Cancel sends nothing.
  await row.getByTestId('repo-delete').click();
  await expectCancelFocused(page);
  await expect(page.getByTestId('repo-delete-request-line')).toHaveText('DELETE /_snapshot/ap-new');
  await dialog(page).getByRole('button', { name: 'Cancel' }).click();
  expect(sent.filter((s) => s.startsWith('DELETE'))).toEqual([]);
  await expect(page.getByTestId('repo-row')).toHaveCount(3);
  await row.getByTestId('repo-delete').click();
  await dialog(page).getByRole('button', { name: 'Delete repository' }).click();
  await expect(page.getByTestId('repo-notice')).toContainText('Repository ap-new was removed');
  await expect(page.getByTestId('repo-row')).toHaveCount(2);
});

test('the snapshot list is searched, sorted and filtered by state on the server', async ({ page }) => {
  await openScreen(page, 'sub-list');
  await expect(page.getByTestId('snap-count')).toHaveText('14 snapshots');
  await page.getByTestId('snap-repo').selectOption('ap-fs');
  await page.getByTestId('snap-search').fill('nightly-01');
  await expect(page.getByTestId('snap-count')).toHaveText('5 of 14 snapshots');
  await page.getByTestId('snap-search').fill('');
  await expect(page.getByTestId('snap-count')).toHaveText('14 snapshots');
  await page.getByTestId('snap-state-FAILED').click();
  await expect(page.getByTestId('snap-count')).toHaveText('1 of 14 snapshots');
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page).first()).toContainText('nightly-004');
  await page.getByTestId('snap-state-FAILED').click();
  await page.getByTestId('snap-state-PARTIAL').click();
  await expect(page.getByTestId('snap-count')).toHaveText('2 of 14 snapshots');
  await page.getByTestId('snap-state-PARTIAL').click();
  await page.getByTestId('snap-search').fill('zzzz-none');
  await expect(page.getByText('No snapshot matches the filter.')).toBeVisible();
  await page.getByTestId('snap-search').fill('');
  await expect(page.getByTestId('snap-count')).toHaveText('14 snapshots');

  const name = page.getByRole('columnheader', { name: /^Name$/ });
  await name.getByRole('button').click();
  await expect(name).toHaveAttribute('aria-sort', /ascending|descending/);
  const first = await rows(page).first().innerText();
  await name.getByRole('button').click();
  await expect.poll(async () => rows(page).first().innerText()).not.toBe(first);
});

test('the detail drawer shows the failures of a failed snapshot and the metadata of another', async ({ page }) => {
  await openScreen(page, 'sub-list');
  await rowOf(page, 'nightly-004').getByTestId('snap-details').click();
  const drawer = page.getByTestId('snap-detail');
  await expect(drawer).toBeVisible();
  await expect(drawer.getByRole('heading', { name: 'nightly-004' })).toBeVisible();
  await expect(page.getByTestId('snap-detail-indices')).toBeVisible();
  await expect(page.getByTestId('snap-detail-failures')).toContainText('IndexShardSnapshotFailedException');
  await page.getByTestId('snap-detail-close').click();
  await expect(drawer).toHaveCount(0);
  await rowOf(page, 'nightly-005').getByTestId('snap-name').click();
  await expect(page.getByTestId('snap-detail-metadata')).toBeVisible();
  await expect(page.getByTestId('snap-detail-shards')).toBeVisible();
  await page.getByTestId('snap-detail-close').click();
});

test('creating a snapshot shows the review, an error verbatim, and then runs on the Running tab', async ({ page }) => {
  await openScreen(page, 'sub-list');
  const sent = writes(page);
  await page.getByTestId('snap-create').click();
  await page.getByTestId('snap-create-name').fill('nightly-001');
  await page.getByTestId('snap-create-indices').fill('logs-*');
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await expect(page.getByTestId('snap-create-review-line')).toHaveText('PUT /_snapshot/ap-fs/nightly-001?wait_for_completion=false');
  await expect(page.getByTestId('snap-create-review')).toContainText('logs-*');
  expect(sent).toEqual([]);
  // The name is taken: Elasticsearch's own words are shown.
  await dialog(page).getByRole('button', { name: 'Create snapshot', exact: true }).click();
  await expect(dialog(page).getByRole('alert')).toContainText('snapshot with the same name already exists');
  await page.getByTestId('snap-create-back').click();
  await page.getByTestId('snap-create-name').fill('manual-run');
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await dialog(page).getByRole('button', { name: 'Create snapshot', exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('snap-notice')).toContainText('Snapshot manual-run was started.');
  await page.getByTestId('snap-notice').getByRole('link', { name: 'Follow it on the Running tab' }).click();
  await expect(page.getByTestId('running-snapshot')).toHaveCount(1);
  const card = page.getByTestId('running-snapshot').first();
  await expect(card).toContainText('manual-run');
  await expect(card.getByRole('progressbar')).toBeVisible();
  const before = Number(await card.getByRole('progressbar').first().getAttribute('aria-valuenow'));
  await page.waitForTimeout(1500);
  await page.getByTestId('running-refresh').click();
  await expect
    .poll(async () => Number(await page.getByTestId('running-snapshot').first().getByRole('progressbar').first().getAttribute('aria-valuenow')))
    .toBeGreaterThan(before);
});

test('a multi-delete lists the exact names, Cancel sends nothing, and the wildcard guard refuses', async ({ page }) => {
  await openScreen(page, 'sub-list');
  const sent = writes(page);
  await expect(page.getByTestId('snap-delete-selected')).toBeDisabled();
  await page.getByRole('checkbox', { name: 'Select row 1', exact: true }).check();
  await page.getByRole('checkbox', { name: 'Select row 2', exact: true }).check();
  await expect(page.getByTestId('snap-selection')).toContainText('2 selected');
  const first = (await rows(page).nth(0).getByTestId('snap-name').innerText()).trim();
  const second = (await rows(page).nth(1).getByTestId('snap-name').innerText()).trim();
  await page.getByTestId('snap-delete-selected').click();
  await expectCancelFocused(page);
  const names = page.getByTestId('delete-names').getByRole('listitem');
  await expect(names).toHaveCount(2);
  await expect(names).toHaveText([first, second]);
  await expect(page.getByTestId('delete-request-line')).toHaveText(`DELETE /_snapshot/ap-fs/${first},${second}`);
  await dialog(page).getByRole('button', { name: 'Cancel' }).click();
  expect(sent).toEqual([]);
  await expect(page.getByTestId('snap-count')).toHaveText(/^15 snapshots$/);

  // The server refuses a wildcard without the exact confirmation, and a confirmation that does not match.
  const headers = { 'X-Requested-With': 'aperio' };
  const guard = await page.request.post(api('repositories/ap-fs/snapshots/_delete'), { headers, data: { names: ['nightly-*'] } });
  expect(guard.status()).toBe(400);
  const wrong = await page.request.post(api('repositories/ap-fs/snapshots/_delete'), {
    headers,
    data: { names: ['nightly-*'], confirm_names: ['nightly-001'] },
  });
  expect(wrong.ok()).toBe(false);
  await page.getByTestId('snap-selection').getByRole('button', { name: 'Clear selection' }).click();
  await page.getByTestId('running-refresh').count();
  await page.reload();
  await expect(page.getByTestId('snap-count')).toHaveText('15 snapshots');

  // The confirmed delete goes through and the rows disappear.
  await page.getByRole('checkbox', { name: 'Select row 1', exact: true }).check();
  await page.getByRole('checkbox', { name: 'Select row 2', exact: true }).check();
  const a = (await rows(page).nth(0).getByTestId('snap-name').innerText()).trim();
  const b = (await rows(page).nth(1).getByTestId('snap-name').innerText()).trim();
  await page.getByTestId('snap-delete-selected').click();
  await dialog(page).getByRole('button', { name: 'Delete 2 snapshots' }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('snap-notice')).toContainText('2 snapshots deleted.');
  await expect(page.getByTestId('snap-count')).toHaveText('13 snapshots');
  await expect(rowOf(page, a)).toHaveCount(0);
  await expect(rowOf(page, b)).toHaveCount(0);
});

test('restore previews the open indices, renames them, shows the review and an error verbatim', async ({ page }) => {
  await openScreen(page, 'sub-list');
  await rowOf(page, 'nightly-002').getByTestId('snap-restore').click();
  await expect(page.getByTestId('restore-summary')).toBeVisible();
  // Without a rename every index of the snapshot exists in the cluster and is open.
  await expect(page.getByTestId('restore-conflicts')).toBeVisible();
  expect(await page.getByTestId('restore-warning').count()).toBeGreaterThan(0);
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await expect(page.getByTestId('restore-review-conflicts')).toBeVisible();
  await expect(page.getByTestId('restore-review-line')).toHaveText('POST /_snapshot/ap-fs/nightly-002/_restore?wait_for_completion=false');
  // Elasticsearch's refusal is shown as it came.
  await dialog(page).getByRole('button', { name: 'Restore', exact: true }).click();
  await expect(dialog(page).getByText(/snapshot_restore_exception/)).toContainText('an open index with same name already exists in the cluster');
  await page.getByTestId('restore-back').click();

  // A rename clears the warnings.
  await page.getByTestId('restore-rename-pattern').fill('(.+)');
  await page.getByTestId('restore-rename-replacement').fill('restored-$1');
  await expect(page.getByTestId('restore-conflicts')).toHaveCount(0);
  await expect(page.getByTestId('restore-warning')).toHaveCount(0);
  await expect(page.getByTestId('restore-row').first()).toContainText('restored-');
  // Invalid JSON in the settings override blocks the review.
  await setEditor(page, 'restore-settings', '{"index.number_of_replicas": ');
  await expect(dialog(page).getByText('The index settings must be a valid JSON object.')).toBeVisible();
  await expect(dialog(page).getByRole('button', { name: 'Review request' })).toBeDisabled();
  await setEditor(page, 'restore-settings', '{"index.number_of_replicas": 0}');
  await expect(dialog(page).getByRole('button', { name: 'Review request' })).toBeEnabled();
  await dialog(page).getByRole('button', { name: 'Review request' }).click();
  await expect(page.getByTestId('restore-review')).toContainText('"rename_pattern": "(.+)"');
  await expect(page.getByTestId('restore-review')).toContainText('"rename_replacement": "restored-$1"');
  await dialog(page).getByRole('button', { name: 'Restore', exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('snap-notice')).toContainText('The restore of nightly-002 was accepted.');

  await page.getByTestId('sub-running').click();
  await expect(page.getByTestId('running-restore').first()).toBeVisible();
  await expect(page.getByTestId('running-restore').first().getByRole('progressbar').first()).toBeVisible();
});

for (const scheme of ['light', 'dark'] as const) {
  test(`${scheme}: the screens fit a 400 px window without a horizontal page scroll`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 400, height: 800 });
    await openScreen(page);
    await expect(page.getByTestId('repo-table')).toBeVisible();
    await noHorizontalScroll(page);
    await page.screenshot({ path: `e2e/screenshots/snapshots-repos-${scheme}-400.png` });
    await page.getByTestId('sub-list').click();
    await expect(page.getByTestId('snap-count')).toBeVisible();
    await expect(rows(page).first()).toBeVisible();
    await noHorizontalScroll(page);
    await page.screenshot({ path: `e2e/screenshots/snapshots-list-${scheme}-400.png` });
    await rows(page).first().getByTestId('snap-restore').click();
    await expect(page.getByTestId('restore-summary')).toBeVisible();
    await noHorizontalScroll(page);
    await page.screenshot({ path: `e2e/screenshots/snapshots-restore-${scheme}-400.png` });
    await dialog(page).getByRole('button', { name: 'Cancel' }).click();
    await rows(page).first().getByTestId('snap-details').click();
    await expect(page.getByTestId('snap-detail')).toBeVisible();
    await noHorizontalScroll(page);
    await page.screenshot({ path: `e2e/screenshots/snapshots-detail-${scheme}-400.png` });
    await page.getByTestId('snap-detail-close').click();
    await page.getByTestId('sub-running').click();
    await expect(page.getByTestId('running-panel')).toBeVisible();
    await noHorizontalScroll(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.screenshot({ path: `e2e/screenshots/snapshots-running-${scheme}.png` });
    await page.getByTestId('sub-list').click();
    await expect(rows(page).first()).toBeVisible();
    await page.screenshot({ path: `e2e/screenshots/snapshots-list-${scheme}.png` });
  });
}

test('the hint bubbles of the restore dialog stay inside the window and are not clipped at 400 px', async ({ page }) => {
  await page.setViewportSize({ width: 400, height: 800 });
  await openScreen(page, 'sub-list');
  await rowOf(page, 'nightly-002').getByTestId('snap-restore').click();
  await expect(page.getByTestId('restore-summary')).toBeVisible();
  const hints = page.getByTestId('restore-form').getByTestId('hint');
  const n = await hints.count();
  expect(n).toBeGreaterThan(3);
  for (let i = 0; i < n; i++) {
    const h = hints.nth(i);
    await h.scrollIntoViewIfNeeded();
    await h.focus();
    const bubble = page.getByTestId('hint-text');
    await expect(bubble).toBeVisible();
    const box = (await bubble.boundingBox())!;
    expect(box.x, `hint ${i} left edge`).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width, `hint ${i} right edge`).toBeLessThanOrEqual(400);
    expect(box.y, `hint ${i} top edge`).toBeGreaterThanOrEqual(0);
    expect(box.y + box.height, `hint ${i} bottom edge`).toBeLessThanOrEqual(800);
    // Nothing paints over the bubble (a clipping box or a later sibling would): its middle hits the bubble.
    const onTop = await bubble.evaluate((el) => {
      const r = el.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return hit !== null && (el === hit || el.contains(hit));
    });
    expect(onTop, `hint ${i} is covered`).toBe(true);
    await h.blur(); // closes the bubble
    await expect(bubble).toHaveCount(0);
  }
  await noHorizontalScroll(page);
});
