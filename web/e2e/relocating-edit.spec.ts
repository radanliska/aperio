import { expect, test, type Locator, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Backlog item 12: the Limits strip of the Relocating tab edits the throttling and rebalancing
 * settings in place (staged edits, review dialog with the diff and the acknowledgement, target
 * persistent or transient, reset), writing through PUT /settings. Runs against the mock started
 * with `--indices 300 --nodes 12 --relocating 0 --forbid-setting node_concurrent_outgoing_recoveries`
 * (scripts/e2e.sh group `relocating-edit`): the permission pre-check answers "granted", and a write
 * of the outgoing-recoveries limit is refused with a 403. The settings end the way they began.
 */
const SHOT = 'e2e/screenshots';
const K = {
  recoveries: 'cluster.routing.allocation.node_concurrent_recoveries',
  incoming: 'cluster.routing.allocation.node_concurrent_incoming_recoveries',
  outgoing: 'cluster.routing.allocation.node_concurrent_outgoing_recoveries',
  rebalance: 'cluster.routing.rebalance.enable',
  speed: 'indices.recovery.max_bytes_per_sec',
};

const strip = (page: Page) => page.getByTestId('reloc-settings');
const view = (page: Page, key: string) => strip(page).locator(`[data-key="${key}"]`);
const row = (page: Page, key: string): Locator => page.locator(`[data-testid="limit-row"][data-key="${key}"]`);

async function open(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(view(page, K.recoveries).locator('.v')).toHaveText('2');
  // The strip links to the full Settings tab.
  await expect(page.getByTestId('limits-all-settings')).toHaveAttribute('href', `#/c/${CLUSTER}/settings`);
}

async function startEdit(page: Page): Promise<void> {
  await page.getByTestId('limits-edit').click();
  await expect(page.getByTestId('limits-editor')).toBeVisible();
  await expect(page.getByTestId('limit-row')).toHaveCount(8);
}

/** Opens the review, acknowledges, and applies; returns the (closed or still open) dialog. */
async function reviewAndApply(page: Page, opts: { expectApplied?: boolean } = {}): Promise<Locator> {
  await page.getByTestId('limits-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /^Apply change/ }).click();
  if (opts.expectApplied !== false) await expect(dialog).toBeHidden();
  return dialog;
}

test('the strip offers Edit, and the editor has a type-appropriate control per limit', async ({ page }) => {
  await open(page);
  const edit = page.getByTestId('limits-edit');
  await expect(edit).toBeEnabled();
  await startEdit(page);

  // Numbers for the concurrency limits, a text box with a unit for the byte rate, selects for the two enables.
  for (const key of [K.recoveries, K.incoming, K.outgoing, 'cluster.routing.allocation.cluster_concurrent_rebalance', 'indices.recovery.max_concurrent_operations']) {
    await expect(row(page, key).locator('input[type="number"]')).toBeVisible();
  }
  await expect(row(page, K.speed).locator('input[type="text"]')).toHaveValue('40mb');
  await expect(row(page, K.speed)).toContainText('= 40.0 MB');
  await expect(row(page, K.rebalance).getByRole('combobox')).toHaveValue('all');
  await expect(row(page, 'cluster.routing.allocation.enable').getByRole('combobox')).toHaveValue('all');
  await expect(row(page, K.rebalance).getByRole('combobox').locator('option')).toHaveText(['all', 'primaries', 'replicas', 'none']);
  // Each row says where its value comes from; nothing is pending yet.
  await expect(row(page, K.recoveries).getByTestId('limit-source')).toHaveText('default');
  await expect(page.getByTestId('limits-review')).toBeDisabled();
  // Persistent is the default target; the note for transient appears with the choice.
  await expect(page.getByTestId('limits-target')).toHaveValue('persistent');
  await expect(page.getByTestId('limits-target-note')).toContainText('survive a full cluster restart');
  await page.screenshot({ path: `${SHOT}/relocating-limits-edit.png` });
  await page.getByTestId('limits-cancel').click();
  await expect(page.getByTestId('limits-editor')).toHaveCount(0);
});

test('stage, review, apply to persistent; the strip reloads; reset puts the defaults back', async ({ page }) => {
  await open(page);
  await startEdit(page);

  // Invalid input is shown at the row and blocks the review.
  const speed = row(page, K.speed).locator('input[type="text"]');
  await speed.fill('80');
  await expect(row(page, K.speed).getByRole('alert')).toContainText('unit');
  await expect(page.getByTestId('limits-review')).toBeDisabled();
  await speed.fill('120mb');
  await expect(row(page, K.speed)).toContainText('= 120 MB');
  await row(page, K.recoveries).locator('input[type="number"]').fill('-3');
  await expect(row(page, K.recoveries).getByRole('alert')).toContainText('minimum is 0');
  await row(page, K.recoveries).locator('input[type="number"]').fill('4');
  await row(page, K.rebalance).getByRole('combobox').selectOption('primaries');
  await expect(page.getByTestId('limits-pending')).toContainText('3 pending changes');
  // Typing the current value again drops the edit.
  await row(page, K.incoming).locator('input[type="number"]').fill('3');
  await expect(page.getByTestId('limits-pending')).toContainText('4 pending changes');
  await row(page, K.incoming).locator('input[type="number"]').fill('2');
  await expect(page.getByTestId('limits-pending')).toContainText('3 pending changes');

  // The review shows the diff, the target, and needs the acknowledgement.
  await page.getByTestId('limits-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Review 3 changes');
  await expect(dialog.getByTestId('review-target')).toHaveText('persistent');
  await expect(dialog).toContainText(K.recoveries);
  await expect(dialog).toContainText('120mb');
  await expect(dialog).toContainText('primaries');
  const apply = dialog.getByRole('button', { name: /^Apply changes/ });
  await expect(apply).toBeDisabled();
  await page.screenshot({ path: `${SHOT}/relocating-limits-review.png` });
  await dialog.getByLabel(/I understand/).check();
  await expect(apply).toBeEnabled();
  await apply.click();
  await expect(dialog).toBeHidden();

  // The strip reloaded: new values with their source, the warning for a rebalance that is not "all".
  await expect(page.getByTestId('limits-notice')).toContainText('Applied 3 changes to the persistent settings');
  await expect(view(page, K.recoveries).locator('.v')).toHaveText('4');
  await expect(view(page, K.recoveries)).toContainText('persistent');
  await expect(view(page, K.speed).locator('.v')).toHaveText('120mb');
  await expect(view(page, K.rebalance).locator('.v')).toHaveText('primaries');
  await expect(page.getByTestId('reloc-why')).toContainText('rebalance is "primaries"');

  // Reset: only keys set in the chosen target have the button.
  await startEdit(page);
  await expect(row(page, K.recoveries).getByTestId('limit-source')).toHaveText('persistent');
  await expect(row(page, K.incoming).getByRole('button', { name: /^Reset/ })).toHaveCount(0);
  await row(page, K.recoveries).getByRole('button', { name: /^Reset/ }).click();
  await row(page, K.speed).getByRole('button', { name: /^Reset/ }).click();
  await row(page, K.rebalance).getByRole('button', { name: /^Reset/ }).click();
  await expect(row(page, K.recoveries)).toContainText('default');
  await page.getByTestId('limits-review').click();
  await expect(page.getByRole('dialog')).toContainText('Review 3 changes');
  await expect(page.getByRole('dialog').locator('.change.reset')).toHaveCount(3);
  await page.getByRole('dialog').getByLabel(/I understand/).check();
  await page.getByRole('dialog').getByRole('button', { name: /^Apply changes/ }).click();
  await expect(page.getByRole('dialog')).toBeHidden();
  await expect(view(page, K.recoveries).locator('.v')).toHaveText('2');
  await expect(view(page, K.recoveries)).not.toContainText('persistent');
  await expect(view(page, K.speed).locator('.v')).toHaveText('40mb');
  await expect(page.getByTestId('reloc-why')).toHaveCount(0);
});

test('the transient target says it is discouraged, masks and resets correctly', async ({ page }) => {
  await open(page);
  await startEdit(page);
  await page.getByTestId('limits-target').selectOption('transient');
  await expect(page.getByTestId('limits-target-note')).toContainText('no longer recommends transient settings');
  await row(page, K.recoveries).locator('input[type="number"]').fill('5');
  await page.getByTestId('limits-review').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByTestId('review-target')).toHaveText('transient');
  await expect(dialog.getByTestId('transient-warning')).toContainText('no longer recommends');
  await page.screenshot({ path: `${SHOT}/relocating-limits-review-transient.png` });
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /^Apply change/ }).click();
  await expect(dialog).toBeHidden();
  await expect(view(page, K.recoveries).locator('.v')).toHaveText('5');
  await expect(view(page, K.recoveries)).toContainText('transient');

  // A reset in the persistent target is not possible for a transient value (disabled, with the reason) ...
  await startEdit(page);
  const resetPersistent = row(page, K.recoveries).getByRole('button', { name: /Reset/ });
  await expect(resetPersistent).toBeDisabled();
  await expect(resetPersistent).toHaveAttribute('title', /switch the target to transient/);
  // ... and works with the transient target.
  await page.getByTestId('limits-target').selectOption('transient');
  await row(page, K.recoveries).getByRole('button', { name: /^Reset/ }).click();
  await page.getByTestId('limits-review').click();
  await page.getByRole('dialog').getByLabel(/I understand/).check();
  await page.getByRole('dialog').getByRole('button', { name: /^Apply change/ }).click();
  await expect(page.getByRole('dialog')).toBeHidden();
  await expect(view(page, K.recoveries).locator('.v')).toHaveText('2');
  await expect(view(page, K.recoveries)).not.toContainText('transient');
});

test('a refused write shows the privilege from the 403 and changes nothing', async ({ page }) => {
  await open(page);
  await startEdit(page);
  await row(page, K.outgoing).locator('input[type="number"]').fill('4');
  const dialog = await reviewAndApply(page, { expectApplied: false });
  const alert = dialog.getByRole('alert');
  await expect(alert).toContainText('Insufficient permissions');
  await expect(alert).toContainText('Missing privilege');
  await expect(alert).toContainText('manage');
  await expect(alert).toContainText('Nothing was changed');
  await page.screenshot({ path: `${SHOT}/relocating-limits-forbidden.png` });
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
  // The staged edit is still there to fix or discard; the strip shows the old values.
  await expect(page.getByTestId('limits-pending')).toContainText('1 pending change');
  await page.getByTestId('limits-cancel').click();
  await expect(view(page, K.recoveries).locator('.v')).toHaveText('2');
  await expect(strip(page).locator(`[data-key="${K.outgoing}"]`)).toHaveCount(0); // still the default: not shown
});

test('screenshots in light and dark', async ({ page }) => {
  await open(page);
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: `${SHOT}/relocating-limits-${scheme}-view.png`, clip: { x: 0, y: 0, width: 1440, height: 260 } });
    await startEdit(page);
    await row(page, K.recoveries).locator('input[type="number"]').fill('4');
    await row(page, K.rebalance).getByRole('combobox').selectOption('none');
    await row(page, K.speed).locator('input[type="text"]').fill('80');
    await page.screenshot({ path: `${SHOT}/relocating-limits-${scheme}-edit.png` });
    await row(page, K.speed).locator('input[type="text"]').fill('120mb');
    await page.getByTestId('limits-review').click();
    await page.screenshot({ path: `${SHOT}/relocating-limits-${scheme}-review.png` });
    await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
    await page.getByTestId('limits-cancel').click();
  }
});
