import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, counts, login, waitForRows } from './helpers';
import { gridState, openGrid, scrollerOf, waitGridComplete } from './gridhelpers';

test.describe.configure({ mode: 'serial' });

const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });
const rowBoxes = (page: Page) => page.locator('.body [role=row] input[type=checkbox]');

async function openIndices(page: Page): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);
}

/** Filters the list to names that exist in the mock and are safe to play with. */
async function filterIndices(page: Page, q: string): Promise<number> {
  await page.getByPlaceholder(/Filter by name/).fill(q);
  await expect(page.locator('.count')).toContainText(' of '); // matched differs from total: the filter was applied
  await waitForRows(page);
  return (await counts(page)).matched;
}

async function selectFirst(page: Page, n: number): Promise<string[]> {
  await rowBoxes(page).nth(1).click();
  if (n > 1) await rowBoxes(page).nth(n).click({ modifiers: ['Shift'] });
  await expect(page.getByTestId('selection-bar')).toContainText(`${n} selected`);
  const names: string[] = [];
  for (let i = 1; i <= n; i++) {
    const row = rowBoxes(page).nth(i).locator('xpath=ancestor::*[@role="row"][1]');
    names.push((await row.locator('.mono').innerText()).trim());
  }
  return names;
}

test('the action bar is disabled without a selection and enabled with one', async ({ page }) => {
  await login(page);
  await openIndices(page);
  const bar = page.getByTestId('ops-bar');
  await expect(bar.getByRole('button', { name: 'Refresh' })).toBeDisabled();
  await expect(bar.getByRole('button', { name: 'Delete' })).toBeDisabled();
  await filterIndices(page, 'metrics-jvm*');
  await selectFirst(page, 2);
  for (const name of ['Open', 'Close', 'Delete', 'Refresh', 'Flush', 'Force merge', 'Clear cache']) {
    await expect(bar.getByRole('button', { name, exact: true })).toBeEnabled();
  }
});

test('refresh of selected indices runs without a confirmation and shows the result', async ({ page }) => {
  await login(page);
  await openIndices(page);
  await filterIndices(page, 'metrics-jvm*');
  await selectFirst(page, 3);
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Refresh' }).click();
  const run = page.getByTestId('op-run-dialog');
  await expect(run).toBeVisible();
  await expect(page.getByTestId('op-summary')).toHaveText('Refreshed 3 of 3 indices.');
  await shot(page, 'ops-result');
  await page.getByTestId('op-close').click();
  await expect(run).toBeHidden();
});

test('close needs a confirmation, shows what it will do, and the list shows the new status; open reverts', async ({ page }) => {
  await login(page);
  await openIndices(page);
  await filterIndices(page, 'metrics-system*');
  const names = await selectFirst(page, 2);
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Close', exact: true }).click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toBeVisible();
  await expect(dlg).toContainText('Close 2 indices?');
  for (const n of names) await expect(dlg.getByTestId('confirm-names')).toContainText(n);
  await expect(dlg).toContainText('Closed indices cannot be searched');
  await expect(dlg.getByTestId('confirm-phrase')).toHaveCount(0); // closing needs no typed word
  await shot(page, 'ops-confirm-close');
  await dlg.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('op-summary')).toContainText('Closed 2 of 2 indices.');
  await page.getByTestId('op-close').click();
  // the lists refreshed: the two rows are closed now
  await expect.poll(async () => (await page.locator('.body [role=row]').filter({ hasText: names[0]! }).innerText()).includes('close')).toBe(true);
  // open them again (no confirmation for a names selection)
  await expect(page.getByTestId('selection-bar')).toContainText('2 selected');
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Open', exact: true }).click();
  await expect(page.getByTestId('op-summary')).toContainText('Opened 2 of 2 indices.');
  await page.getByTestId('op-close').click();
  await expect.poll(async () => (await page.locator('.body [role=row]').filter({ hasText: names[0]! }).innerText()).includes('open')).toBe(true);
});

test('delete: Escape cancels, the typed word is required, then the indices are gone', async ({ page, browserName }) => {
  await login(page);
  await openIndices(page);
  await filterIndices(page, 'storefront-*');
  const before = (await counts(page)).total;
  const names = await selectFirst(page, 2);
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Delete' }).click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toContainText('Delete 2 indices?');
  await expect(dlg).toContainText('permanently removes its data');
  const ok = dlg.getByTestId('confirm-ok');
  await expect(ok).toBeDisabled();
  await expect(dlg.getByTestId('confirm-phrase')).toBeFocused();
  await shot(page, 'ops-confirm-delete');

  // Escape cancels and nothing was deleted
  await page.keyboard.press('Escape');
  await expect(dlg).toBeHidden();
  expect((await counts(page)).total).toBe(before);

  await page.getByTestId('ops-bar').getByRole('button', { name: 'Delete' }).click();
  await expect(ok).toBeDisabled();
  await dlg.getByTestId('confirm-phrase').fill('delet');
  await expect(ok).toBeDisabled();
  await dlg.getByTestId('confirm-phrase').fill('delete');
  await expect(ok).toBeEnabled();

  // focus stays inside the dialog while tabbing
  for (let i = 0; i < 6; i++) {
    // WebKit on macOS moves focus to buttons only with Option+Tab
    await page.keyboard.press(browserName === 'webkit' ? 'Alt+Tab' : 'Tab');
    expect(await page.evaluate(() => !!document.activeElement?.closest('dialog'))).toBe(true);
  }

  await ok.click();
  await expect(page.getByTestId('op-summary')).toContainText('Deleted 2 of 2 indices.');
  await page.getByTestId('op-close').click();
  await expect.poll(async () => (await counts(page)).total).toBe(before - 2);
  await expect(page.getByTestId('selection-bar')).toContainText('No indices selected');
  for (const n of names) await expect(page.locator('.body [role=row]').filter({ hasText: n })).toHaveCount(0);
});

test('filter mode: confirm shows the exact count and the filter; a long run shows progress and can be cancelled', async ({ page }) => {
  await login(page);
  await openIndices(page);
  const matched = await filterIndices(page, 'logs-*');
  expect(matched).toBeGreaterThan(1000);
  await page.getByRole('button', { name: /Select all .* matching/ }).or(page.getByLabel('Select visible rows, or clear the selection')).first().click();
  await page.getByRole('button', { name: /Select all .* matching/ }).click();
  await expect(page.getByTestId('selection-bar')).toContainText('matching indices are selected');

  // delete by filter needs the number, not the word
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Delete' }).click();
  const dlg = page.getByTestId('confirm-dialog');
  const countText = matched.toLocaleString('en-US');
  await expect(dlg).toContainText(`Delete ${countText} indices?`);
  await expect(dlg).toContainText('name matches "logs-*"');
  await dlg.getByTestId('confirm-phrase').fill('delete');
  await expect(dlg.getByTestId('confirm-ok')).toBeDisabled();
  await dlg.getByTestId('confirm-phrase').fill(String(matched));
  await expect(dlg.getByTestId('confirm-ok')).toBeEnabled();
  await dlg.getByTestId('confirm-cancel').click();
  await expect(dlg).toBeHidden();

  // flush by filter: confirm even though it is harmless, then watch progress and cancel
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Flush' }).click();
  await expect(dlg).toContainText(`Flush ${countText} indices?`);
  await expect(dlg).toContainText('refuses to run if the number of matching indices');
  await dlg.getByTestId('confirm-ok').click();
  const progress = page.getByTestId('op-progress');
  await expect(progress).toBeVisible();
  await expect(progress).toContainText('done');
  await shot(page, 'ops-progress');
  // either the run is still going (cancel) or it finished already (result)
  const cancel = page.getByTestId('op-cancel');
  if (await cancel.isVisible()) {
    await cancel.click();
    await expect(page.getByTestId('op-summary')).toContainText(/Cancelled|Flushed/);
  } else {
    await expect(page.getByTestId('op-summary')).toContainText('Flushed');
  }
  await page.getByTestId('op-close').click();
});

test('Cancel while waiting for the server ends the run with a clear message', async ({ page }) => {
  await login(page);
  await openIndices(page);
  await filterIndices(page, 'metrics-jvm*');
  await selectFirst(page, 2);
  await page.route('**/indices/ops', async (route) => {
    await new Promise((r) => setTimeout(r, 4000));
    await route.abort().catch(() => {});
  });
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Flush' }).click();
  await expect(page.getByTestId('op-progress')).toBeVisible();
  await page.getByTestId('op-cancel').click();
  await expect(page.getByTestId('op-summary')).toContainText('Cancelled.');
  await expect(page.getByTestId('op-summary')).toContainText('Batches that already finished stay applied');
  await page.getByTestId('op-close').click();
  await page.unroute('**/indices/ops');
});

test('filter mode run to the end: result text and an updated selection', async ({ page }) => {
  await login(page);
  await openIndices(page);
  const matched = await filterIndices(page, 'metrics-jvm*');
  await page.getByLabel('Select visible rows, or clear the selection').check();
  await page.getByRole('button', { name: /Select all .* matching/ }).click();
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Refresh' }).click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toContainText(`Refresh ${matched.toLocaleString('en-US')} indices?`);
  await dlg.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('op-summary')).toContainText(`Refreshed ${matched.toLocaleString('en-US')} of ${matched.toLocaleString('en-US')} indices.`, { timeout: 60_000 });
  await page.getByTestId('op-close').click();
  await expect(page.getByTestId('selection-bar')).toContainText('No indices selected'); // a filter selection is dropped after the run
});

test('a 409 on expected_count says the selection changed and refreshes the count', async ({ page }) => {
  await login(page);
  await openIndices(page);
  const matched = await filterIndices(page, 'metrics-jvm*');
  await page.getByLabel('Select visible rows, or clear the selection').check();
  await page.getByRole('button', { name: /Select all .* matching/ }).click();
  await page.route('**/indices/ops', (route) =>
    route.fulfill({
      status: 409,
      contentType: 'application/json',
      body: JSON.stringify({ error: { kind: 'conflict', message: `expected ${matched} indices, the filter now matches ${matched + 3}` } }),
    }),
  );
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Force merge' }).click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg.getByLabel('Max number of segments')).toBeVisible();
  await dlg.getByLabel('Max number of segments').fill('0');
  await expect(dlg.getByTestId('confirm-ok')).toBeDisabled();
  await dlg.getByLabel('Max number of segments').fill('1');
  await expect(dlg.getByTestId('confirm-ok')).toBeEnabled();
  await dlg.getByTestId('confirm-ok').click();
  const run = page.getByTestId('op-run-dialog');
  await expect(run).toContainText('The selection changed');
  await expect(run).toContainText('Review the selection');
  await shot(page, 'ops-conflict');
  await page.getByTestId('op-close').click();
  await page.unroute('**/indices/ops');
  // the selection is still a filter selection with the current count
  await expect(page.getByTestId('selection-bar')).toContainText(`All ${matched.toLocaleString('en-US')} matching`);
});

test('a 403 shows the missing privilege', async ({ page }) => {
  await login(page);
  await openIndices(page);
  await filterIndices(page, 'metrics-jvm*');
  await selectFirst(page, 1);
  await page.route('**/indices/ops', (route) =>
    route.fulfill({
      status: 403,
      contentType: 'application/json',
      body: JSON.stringify({
        error: { kind: 'forbidden', message: 'action [indices:admin/close] is unauthorized', es: { status: 403, type: 'security_exception', reason: 'denied', privilege: 'indices:admin/close' } },
      }),
    }),
  );
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Close', exact: true }).click();
  await page.getByTestId('confirm-dialog').getByTestId('confirm-ok').click();
  const run = page.getByTestId('op-run-dialog');
  await expect(run).toContainText('Insufficient permissions');
  await expect(run).toContainText('indices:admin/close');
  await page.getByTestId('op-close').click();
});

test('partial failures are listed and can be copied', async ({ page, context, browserName }) => {
  test.skip(browserName !== 'chromium', 'Browser limitation: only Chromium can grant the clipboard-read permission, so the copied text cannot be read back.');
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  await login(page);
  await openIndices(page);
  await filterIndices(page, 'metrics-jvm*');
  const names = await selectFirst(page, 2);
  const body =
    `${JSON.stringify({ type: 'progress', done: 0, total: 2, failed: 0 })}\n` +
    `${JSON.stringify({ type: 'progress', done: 1, total: 2, failed: 1 })}\n` +
    `${JSON.stringify({ type: 'result', done: 1, failed: [{ index: names[1], status: 403, reason: 'no permission for this index' }] })}\n`;
  await page.route('**/indices/ops', (route) => route.fulfill({ status: 200, contentType: 'application/x-ndjson', body }));
  await page.getByTestId('ops-bar').getByRole('button', { name: 'Flush' }).click();
  await expect(page.getByTestId('op-summary')).toHaveText('Flushed 1 of 2 indices; 1 failed.');
  const failures = page.getByTestId('op-failures');
  await expect(failures).toContainText(names[1]!);
  await expect(failures).toContainText('403');
  await expect(failures).toContainText('no permission for this index');
  await page.getByTestId('op-copy').click();
  await expect(page.getByText('Copied.')).toBeVisible();
  const clip = await page.evaluate(() => navigator.clipboard.readText());
  expect(clip).toContain(`${names[1]}\t403\tno permission for this index`);
  await shot(page, 'ops-failures');
  await page.getByTestId('op-close').click();
});

test('relocate a shard from the panel: ES refusal is shown, a valid move works', async ({ page }) => {
  await login(page);
  await openGrid(page);
  await page.getByTestId('grid-filter').fill('logs-k8s-ledger-polar-2026.10.22');
  await expect.poll(async () => (await gridState(page)).matched).toBeLessThan(5);
  await waitGridComplete(page);
  await page.getByTestId('zoom-slider').fill('1000');
  await waitGridComplete(page);
  await scrollerOf(page).focus();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  const panel = page.getByTestId('shard-panel');
  await expect(panel).toBeVisible();
  await expect(panel.locator('h2')).toContainText('logs-k8s-ledger-polar-2026.10.22');
  const rows = panel.locator('table tbody tr');
  await expect(rows.first()).toBeVisible();

  // shard 0: first row is the primary, the second the replica on another node
  const replicaNode = (await rows.nth(1).locator('.node a').innerText()).trim();
  await rows.first().getByTestId('relocate-btn').click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toContainText('Relocate shard 0 of logs-k8s-ledger-polar-2026.10.22');
  await expect(dlg).toContainText('Elasticsearch copies the shard');
  const select = dlg.getByTestId('relocate-target');
  await expect(select.locator('option').first()).toBeAttached();
  await select.selectOption(replicaNode);
  await dlg.getByTestId('confirm-ok').click();
  await expect(dlg.getByRole('alert')).toContainText('a copy of this shard is already allocated to this node');
  await shot(page, 'ops-relocate-error');

  // pick a node that holds no copy: the last option that is not the replica's node
  const values = await select.locator('option').evaluateAll((os) => os.map((o) => (o as HTMLOptionElement).value));
  const free = values.filter((v) => v && v !== replicaNode).pop()!;
  await select.selectOption(free);
  await dlg.getByTestId('confirm-ok').click();
  await expect(dlg).toBeHidden();
  await expect(panel).toContainText('Relocation requested');
  await expect(rows.first().locator('.node')).toContainText(free);
});
