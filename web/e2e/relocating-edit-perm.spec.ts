import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Backlog item 12, permission pre-check: the Edit button follows `can_edit` of GET relocations/settings
 * (`POST _security/user/_has_privileges` for the cluster privilege "manage"). The mock is started with
 * `--privileges <mode>` and the spec runs once per mode (scripts/e2e.sh group `relocating-edit-perm`,
 * APERIO_E2E_PERM):
 *   denied       -> the control is greyed out and a hint names the privilege
 *   no-security  -> no _security API (like ReadonlyREST or security off): editable; a refused write
 *                   (the mock refuses the outgoing-recoveries limit) is shown with the privilege name
 *   broken       -> the check itself fails: unknown, editable
 */
const SHOT = 'e2e/screenshots';
const MODE = process.env['APERIO_E2E_PERM'] ?? 'denied';
const OUTGOING = 'cluster.routing.allocation.node_concurrent_outgoing_recoveries';

async function open(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('reloc-settings').locator('[data-key="cluster.routing.allocation.node_concurrent_recoveries"] .v')).toHaveText('2');
}

test('an account without the manage privilege cannot edit: the control is greyed out with a hint', async ({ page }) => {
  test.skip(MODE !== 'denied', 'only for --privileges denied');
  await open(page);
  const edit = page.getByTestId('limits-edit');
  await expect(edit).toBeDisabled();
  // The hint explains it, by hover and by keyboard focus.
  const hint = page.getByTestId('reloc-settings').getByTestId('hint');
  await hint.hover();
  await expect(page.getByTestId('hint-text')).toContainText('cluster privilege "manage"');
  await expect(page.getByTestId('hint-text')).toContainText('Ask an administrator');
  await page.screenshot({ path: `${SHOT}/relocating-limits-cannot-edit.png`, clip: { x: 0, y: 100, width: 1440, height: 220 } });
  await page.mouse.move(0, 0);
  await hint.focus();
  await expect(page.getByTestId('hint-text')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('hint-text')).toHaveCount(0);
  // The view mode still shows every limit; no editor can be opened.
  await expect(page.getByTestId('limits-editor')).toHaveCount(0);
  await edit.click({ force: true }).catch(() => undefined);
  await expect(page.getByTestId('limits-editor')).toHaveCount(0);
});

test('an unknown permission stays editable, and a refused write names the privilege', async ({ page }) => {
  test.skip(MODE === 'denied', 'only for modes where the check cannot say no');
  await open(page);
  await expect(page.getByTestId('limits-edit')).toBeEnabled();
  await expect(page.getByTestId('reloc-settings').getByTestId('hint')).toHaveCount(0);
  await page.getByTestId('limits-edit').click();
  if (MODE === 'no-security') {
    await page.locator(`[data-testid="limit-row"][data-key="${OUTGOING}"] input[type="number"]`).fill('5');
    await page.getByTestId('limits-review').click();
    const dialog = page.getByRole('dialog');
    await dialog.getByLabel(/I understand/).check();
    await dialog.getByRole('button', { name: /^Apply change/ }).click();
    await expect(dialog.getByRole('alert')).toContainText('Insufficient permissions');
    await expect(dialog.getByRole('alert')).toContainText('manage');
    await page.screenshot({ path: `${SHOT}/relocating-limits-forbidden-unknown.png` });
    await dialog.getByRole('button', { name: 'Cancel' }).click();
  }
});
