import { expect, test, type Locator, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Backlog item 5: the cluster Settings tab lists ALL settings, edits the dynamic ones through a
 * review dialog, and writes them to the persistent or the transient settings. Runs against the
 * mock (about 900 settings with realistic defaults; 188 of them dynamic by the catalog; ES refuses
 * the others with its real error texts). Screenshots go to e2e/screenshots/.
 */

const SHOT = 'e2e/screenshots';

async function open(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/settings`);
  await expect(page.getByRole('heading', { name: 'Cluster settings' })).toBeVisible();
  await expect(page.getByTestId('cs-count')).toHaveText(/\d+ of \d{3,} shown/);
}

const search = (page: Page, text: string) => page.getByTestId('cs-search').fill(text);
const rowOf = (page: Page, key: string): Locator => page.locator(`[data-testid="cs-row"][data-key="${key}"]`);
const input = (row: Locator, key: string) => row.getByLabel(key, { exact: true });

async function counts(page: Page): Promise<{ shown: number; total: number }> {
  const t = (await page.getByTestId('cs-count').innerText()).replace(/,/g, '');
  const m = /(\d+) of (\d+) shown/.exec(t);
  if (!m) throw new Error(`cannot parse "${t}"`);
  return { shown: Number(m[1]), total: Number(m[2]) };
}

/** Review, acknowledge and apply; returns once the dialog is gone. */
async function review(page: Page, opts: { expectApplied?: boolean } = {}): Promise<Locator> {
  await page.getByTestId('cs-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /^Apply change/ }).click();
  if (opts.expectApplied !== false) await expect(dialog).toBeHidden();
  return dialog;
}

test('lists every setting; non-dynamic ones are hidden by default and greyed out when shown', async ({ page }) => {
  const catalogRequests: string[] = [];
  page.on('request', (r) => r.url().includes('/settings/catalog') && catalogRequests.push(r.url()));
  await open(page);

  const { shown, total } = await counts(page);
  expect(total).toBeGreaterThan(900);
  expect(shown).toBeGreaterThan(150);
  expect(shown).toBeLessThan(total / 2); // only the dynamic ones
  expect(catalogRequests).toHaveLength(1);
  expect(catalogRequests[0]).toMatch(/major=\d/);

  // The list is virtualized: only a screenful of rows exists.
  expect(await page.locator('[data-testid="cs-row"]').count()).toBeLessThan(40);

  // A dynamic setting: description, docs link, control, source badge.
  await search(page, 'cluster.routing.allocation.enable');
  const dyn = rowOf(page, 'cluster.routing.allocation.enable');
  await expect(dyn).toContainText('Which kinds of shards may be allocated');
  await expect(dyn.getByRole('link', { name: /Documentation of/ })).toHaveAttribute('href', /^https:\/\/www\.elastic\.co\/docs\/.+/);
  await expect(dyn.getByRole('combobox')).toHaveValue('all');
  await expect(dyn.getByTestId('cs-source')).toHaveText('default');

  // A non-dynamic setting is not listed until the checkbox is ticked.
  await search(page, 'http.port');
  await expect(page.getByText('No setting matches the filters.')).toBeVisible();
  await page.getByTestId('cs-show-nondynamic').check();
  const stat = rowOf(page, 'http.port');
  await expect(stat).toBeVisible();
  await expect(stat).toHaveAttribute('data-dynamic', 'false');
  await expect(stat).toContainText('Not dynamic, or not in the catalog');
  await expect(stat.getByRole('textbox')).toHaveCount(0); // read-only
  await expect(stat.getByRole('button', { name: /Reset/ })).toHaveCount(0);
  expect(await stat.evaluate((el) => Number(getComputedStyle(el).opacity))).toBeLessThan(0.8);
  await page.screenshot({ path: `${SHOT}/cluster-settings-nondynamic.png` });
  expect((await counts(page)).shown).toBe(1);

  // "Try to edit anyway" turns on a plain text editor.
  await page.getByTestId('cs-try-anyway').check();
  await expect(input(stat, 'http.port')).toBeVisible();
  await page.getByTestId('cs-try-anyway').uncheck();
  await expect(stat.getByRole('textbox')).toHaveCount(0);

  // Unchecking hides it again, and the filter counts agree.
  await page.getByTestId('cs-show-nondynamic').uncheck();
  await expect(page.getByText('No setting matches the filters.')).toBeVisible();
  await search(page, '');
  expect((await counts(page)).shown).toBe(shown);
});

test('edit a boolean, a number and a duration through the review dialog (persistent)', async ({ page }) => {
  await open(page);
  await expect(page.getByTestId('cs-target')).toHaveValue('persistent');

  // Boolean: a switch.
  await search(page, 'search.allow_expensive_queries');
  const flag = rowOf(page, 'search.allow_expensive_queries');
  const sw = flag.getByRole('switch');
  await expect(sw).toBeChecked();
  await sw.uncheck();
  await expect(flag.getByTestId('cs-edit-tag')).toHaveText('set'); // overrides the default
  await expect(page.getByTestId('pending-bar')).toContainText('1 pending change');
  await sw.check(); // back to the original: the edit is dropped
  await expect(page.getByTestId('pending-bar')).toHaveCount(0);
  await sw.uncheck();

  // Number with a minimum; an invalid value blocks the review.
  await search(page, 'cluster.max_shards_per_node');
  const num = rowOf(page, 'cluster.max_shards_per_node');
  await input(num, 'cluster.max_shards_per_node').fill('0');
  await expect(num.getByRole('alert')).toContainText('minimum is 1');
  await expect(page.getByTestId('cs-review')).toBeDisabled();
  await input(num, 'cluster.max_shards_per_node').fill('1500');
  await expect(num).not.toContainText('minimum is 1');

  // Duration: unit validation and a readable hint.
  await search(page, 'cluster.info.update.interval');
  const dur = rowOf(page, 'cluster.info.update.interval');
  await input(dur, 'cluster.info.update.interval').fill('45');
  await expect(dur.getByRole('alert')).toContainText('unit');
  await expect(page.getByTestId('cs-review')).toBeDisabled();
  await input(dur, 'cluster.info.update.interval').fill('90s');
  await expect(dur).toContainText('1m 30s');
  await expect(page.getByTestId('pending-bar')).toContainText('3 pending changes');

  await page.getByTestId('cs-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByTestId('review-target')).toHaveText('persistent');
  await expect(dialog).toContainText('persistent cluster settings');
  await expect(dialog.getByTestId('transient-warning')).toHaveCount(0);
  const changes = dialog.getByRole('list', { name: 'Changes' });
  await expect(changes).toContainText('search.allow_expensive_queries');
  await expect(changes.locator('.unset', { hasText: 'not set' })).toHaveCount(3); // all three override a default
  await expect(changes.locator('ins', { hasText: '1500' })).toHaveCount(1);
  await expect(changes.locator('ins', { hasText: '90s' })).toHaveCount(1);
  const apply = dialog.getByRole('button', { name: /^Apply changes/ });
  await expect(apply).toBeDisabled(); // needs the acknowledgement
  await page.screenshot({ path: `${SHOT}/cluster-settings-review-persistent.png` });
  await dialog.getByLabel(/I understand/).check();
  await apply.click();
  await expect(dialog).toBeHidden();
  await expect(page.getByTestId('cs-notice')).toContainText('Applied 3 changes to the persistent settings');

  // The new values are in effect, marked persistent, and only they are overridden.
  await search(page, '');
  await page.getByTestId('cs-only-overridden').check();
  expect((await counts(page)).shown).toBe(3);
  await expect(rowOf(page, 'cluster.max_shards_per_node').getByTestId('cs-source')).toHaveText('persistent');
  await expect(input(rowOf(page, 'cluster.max_shards_per_node'), 'cluster.max_shards_per_node')).toHaveValue('1500');
  await expect(rowOf(page, 'search.allow_expensive_queries').getByRole('switch')).not.toBeChecked();
  await expect(input(rowOf(page, 'cluster.info.update.interval'), 'cluster.info.update.interval')).toHaveValue('90s');
});

test('transient target: warning text, masking, shadowing, and one target per apply', async ({ page }) => {
  await open(page);
  const key = 'search.max_buckets';

  // First a persistent value.
  await search(page, key);
  const row = rowOf(page, key);
  await input(row, key).fill('50000');
  await review(page);
  await expect(row.getByTestId('cs-source')).toHaveText('persistent');

  // The target select and its note.
  const target = page.getByTestId('cs-target');
  await expect(page.getByTestId('cs-target-note')).toContainText('survive a full cluster restart');
  await target.selectOption('transient');
  await expect(page.getByTestId('cs-target-note')).toContainText('no longer recommends transient settings');
  await expect(page.getByTestId('cs-target-note')).toContainText('mask');
  await page.screenshot({ path: `${SHOT}/cluster-settings-transient.png` });

  // A transient write that masks the persistent value.
  await input(row, key).fill('70000');
  await page.getByTestId('cs-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByTestId('review-target')).toHaveText('transient');
  await expect(dialog.getByTestId('transient-warning')).toContainText('no longer recommends transient settings');
  await expect(dialog.getByTestId('transient-warning')).toContainText('clear unexpectedly');
  await expect(dialog.getByTestId('masking-note')).toContainText(key);
  await expect(dialog.getByRole('list', { name: 'Changes' })).toContainText('70000');
  await expect(dialog).toContainText('transient settings of');
  await page.screenshot({ path: `${SHOT}/cluster-settings-review-transient.png` });
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /^Apply change/ }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByTestId('cs-notice')).toContainText('to the transient settings');

  // The transient value wins and shows the masked persistent one.
  await expect(row.getByTestId('cs-source')).toHaveText('transient');
  await expect(row).toContainText('masks persistent 50000');
  await expect(input(row, key)).toHaveValue('70000');

  // Reset is per target: persistent cannot be reset while the target is transient...
  await expect(row.getByRole('button', { name: /^Reset .*transient/ })).toBeEnabled();

  // ...and a persistent write to a key that has a transient value is flagged as shadowed.
  await target.selectOption('persistent');
  await expect(row.getByRole('button', { name: /^Reset .*persistent/ })).toBeEnabled();
  await input(row, key).fill('60000');
  await page.getByTestId('cs-review').click();
  await expect(dialog.getByTestId('shadow-note')).toContainText('transient settings, which take precedence');
  await expect(dialog.getByTestId('review-target')).toHaveText('persistent');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
  await page.getByRole('button', { name: 'Discard all' }).click();

  // Reset the transient value (target transient), then the persistent one.
  await target.selectOption('transient');
  await row.getByRole('button', { name: /^Reset / }).click();
  await review(page);
  await expect(row.getByTestId('cs-source')).toHaveText('persistent');
  await expect(input(row, key)).toHaveValue('50000');
  await target.selectOption('persistent');
  await row.getByRole('button', { name: /^Reset / }).click();
  await review(page);
  await expect(row.getByTestId('cs-source')).toHaveText('default');
  await expect(page.getByTestId('cs-only-overridden')).not.toBeChecked();
});

test('reset to default, undo, and discard all', async ({ page }) => {
  await open(page);
  const key = 'cluster.routing.allocation.node_concurrent_recoveries';
  await search(page, key);
  const row = rowOf(page, key);
  await expect(row.getByRole('button', { name: /^Reset / })).toHaveCount(0); // nothing to reset yet
  await input(row, key).fill('5');
  await row.getByRole('button', { name: /^Undo/ }).click(); // undo drops the edit
  await expect(page.getByTestId('pending-bar')).toHaveCount(0);
  await input(row, key).fill('5');
  await input(row, key).press('Escape'); // so does Escape
  await expect(page.getByTestId('pending-bar')).toHaveCount(0);
  await input(row, key).fill('5');
  await review(page);
  await expect(row.getByTestId('cs-source')).toHaveText('persistent');

  await row.getByRole('button', { name: /^Reset / }).click();
  await expect(row).toContainText('default');
  await page.getByTestId('cs-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('list', { name: 'Changes' })).toContainText('reset');
  await expect(dialog.getByRole('list', { name: 'Changes' })).toContainText('default');
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /^Apply change/ }).click();
  await expect(dialog).toBeHidden();
  await expect(row.getByTestId('cs-source')).toHaveText('default');

  await input(row, key).fill('7');
  await page.getByRole('button', { name: 'Discard all' }).click();
  await expect(page.getByTestId('pending-bar')).toHaveCount(0);
  await expect(input(row, key)).toHaveValue('2');
});

test('Elasticsearch refusals are shown verbatim and nothing changes', async ({ page }) => {
  await open(page);

  // A non-dynamic setting, forced with "try to edit anyway".
  await page.getByTestId('cs-show-nondynamic').check();
  await page.getByTestId('cs-try-anyway').check();
  await search(page, 'node.name');
  const row = rowOf(page, 'node.name');
  await input(row, 'node.name').fill('renamed');
  await expect(row).toContainText('not known to be dynamic');
  await page.getByTestId('cs-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByTestId('unverified-note')).toContainText('node.name');
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /^Apply change/ }).click();
  const alert = dialog.getByRole('alert');
  await expect(alert).toContainText('Elasticsearch rejected the change');
  await expect(alert).toContainText('persistent setting [node.name], not dynamically updateable');
  await expect(alert).toContainText('Nothing was changed');
  await page.screenshot({ path: `${SHOT}/cluster-settings-error.png` });
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await page.getByRole('button', { name: 'Discard all' }).click();

  // An unknown key added by hand, on the transient target.
  await page.getByTestId('cs-target').selectOption('transient');
  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('no.such.setting');
  await page.getByLabel('Setting value').fill('1');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await page.getByTestId('cs-review').click();
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /^Apply change/ }).click();
  await expect(dialog.getByRole('alert')).toContainText('transient setting [no.such.setting], not recognized');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await page.getByRole('button', { name: 'Discard all' }).click();

  // No setting was written by any of the refusals.
  await page.getByTestId('cs-only-overridden').check();
  await expect(page.getByText('No setting matches the filters.')).toBeVisible();
});

test('sections collapse and expand, and the keyboard reaches every control', async ({ page }) => {
  await open(page);
  const groups = page.getByTestId('cs-group');
  const first = groups.first();
  await expect(first).toHaveAttribute('aria-expanded', 'true');
  const before = await page.locator('[data-testid="cs-row"]').count();
  await first.focus();
  await page.keyboard.press('Enter');
  await expect(first).toHaveAttribute('aria-expanded', 'false');
  expect(await page.locator('[data-testid="cs-row"]').count()).toBeLessThan(before + 1);
  await page.getByRole('button', { name: 'Collapse all' }).click();
  expect(await page.locator('[data-testid="cs-row"]').count()).toBe(0);
  await page.getByRole('button', { name: 'Expand all' }).click();
  expect(await page.locator('[data-testid="cs-row"]').count()).toBeGreaterThan(5);

  // Search disables the section toggles and shows every match.
  await search(page, 'recovery');
  await expect(page.getByTestId('cs-group').first()).toBeDisabled();

  // Keyboard: Tab from the search box reaches the toolbar controls in order, space toggles a checkbox.
  await search(page, '');
  await page.getByTestId('cs-search').focus();
  await page.keyboard.press('Tab');
  await expect(page.getByTestId('cs-only-overridden')).toBeFocused();
  await page.keyboard.press('Space');
  await expect(page.getByTestId('cs-only-overridden')).toBeChecked();
  await page.keyboard.press('Space');
  await expect(page.getByTestId('cs-only-overridden')).not.toBeChecked();
  await search(page, 'search.allow_expensive_queries');
  const sw = rowOf(page, 'search.allow_expensive_queries').getByRole('switch');
  await sw.focus();
  await page.keyboard.press('Space');
  await expect(page.getByTestId('pending-bar')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('pending-bar')).toHaveCount(0);
});

for (const dark of [false, true]) {
  test(`screenshots (${dark ? 'dark' : 'light'})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: dark ? 'dark' : 'light' });
    await open(page);
    const tag = dark ? 'dark' : 'light';
    await page.screenshot({ path: `${SHOT}/cluster-settings-${tag}-list.png` });

    // A few staged edits on both kinds of controls, an overridden value, and the transient bar.
    const lowKey = 'cluster.routing.allocation.disk.watermark.low';
    const thrKey = 'cluster.routing.allocation.balance.threshold';
    await search(page, 'cluster.routing.allocation.enable');
    await rowOf(page, 'cluster.routing.allocation.enable').getByRole('combobox').selectOption('primaries');
    await search(page, lowKey);
    await input(rowOf(page, lowKey), lowKey).fill('88%');
    await search(page, thrKey);
    await input(rowOf(page, thrKey), thrKey).fill('abc');
    await search(page, 'watermark'); // the staged rows stay visible next to the matches
    await page.getByTestId('cs-target').selectOption('transient');
    await page.screenshot({ path: `${SHOT}/cluster-settings-${tag}-staged.png` });
    await search(page, thrKey);
    await input(rowOf(page, thrKey), thrKey).fill('1.2');
    await page.getByTestId('cs-review').click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await page.screenshot({ path: `${SHOT}/cluster-settings-${tag}-review.png` });
    await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
    await page.getByRole('button', { name: 'Discard all' }).click();

    await page.getByTestId('cs-show-nondynamic').check();
    await search(page, 'xpack.ml');
    await page.screenshot({ path: `${SHOT}/cluster-settings-${tag}-nondynamic.png` });
  });
}
