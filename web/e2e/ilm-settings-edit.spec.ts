import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login, waitForRows } from './helpers';

/**
 * Assigning an ILM policy through the existing settings editor (mock with `--ilm-managed 60`): the
 * Edit action of every row of the Indices list and the Edit settings button of the index detail
 * lead to it, and its ILM policy field picks a policy from the policy list, stages
 * `index.lifecycle.name` (or its removal), and writes it only after the review and its explicit
 * confirmation. Read and write go through the same API as the rest of the editor.
 */
const field = (page: Page) => page.getByTestId('ilm-field');

async function settingOf(page: Page, index: string): Promise<unknown> {
  const r = await page.request.get(`./api/c/${CLUSTER}/indices/${encodeURIComponent(index)}?sections=settings`);
  expect(r.status()).toBe(200);
  const body = (await r.json()) as { settings: { data: { settings: Record<string, unknown> } } };
  return body.settings.data.settings['index.lifecycle.name'];
}

async function unmanagedIndex(page: Page): Promise<string> {
  const r = await page.request.get(`./api/c/${CLUSTER}/indices?limit=500&sort=name`);
  const rows = ((await r.json()) as { rows: { name: string; status: string }[] }).rows;
  for (const row of rows) {
    if (row.name.startsWith('.') || row.status !== 'open') continue;
    if ((await settingOf(page, row.name)) === undefined) return row.name;
  }
  throw new Error('no index without a policy');
}

test('the Edit action of an Indices row opens the settings editor with the ILM policy field', async ({ page }) => {
  await login(page);
  const name = await unmanagedIndex(page);
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);
  await page.getByPlaceholder('Filter by name (substring or * glob)').fill(name);
  const edit = page.getByTestId('index-edit').first();
  await expect(edit).toBeVisible();
  await expect(edit).toHaveAttribute('aria-label', `Edit settings of ${name}`);
  await edit.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}/settings$`));
  await expect(page.getByRole('tab', { name: 'Settings' })).toHaveAttribute('aria-selected', 'true');
  await expect(field(page)).toBeVisible();
  await expect(page.getByTestId('ilm-field-current')).toHaveText('none');
  await expect(page.getByTestId('ilm-field-assign')).toBeVisible();
  await expect(page.getByTestId('ilm-field-clear')).toHaveCount(0);
  await expect(page.getByTestId('ilm-field-policy-input')).toHaveCount(0);
  await page.screenshot({ path: 'e2e/screenshots/ilm-settings-edit.png' });
});

test('a policy is picked, reviewed, and written to index.lifecycle.name, then removed again', async ({ page }) => {
  await login(page);
  const name = await unmanagedIndex(page);
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(name)}`);
  await expect(field(page)).toBeVisible();
  await page.getByTestId('ilm-field-assign').click();
  const input = page.getByTestId('ilm-field-policy-input');
  await input.fill('ap-');
  const options = page.getByTestId('ilm-field-policy-option');
  await expect(options.first()).toBeVisible();
  const policy = (await options.first().innerText()).trim();
  await options.first().click();
  await expect(input).toHaveValue(policy);
  await page.getByTestId('ilm-field-stage').click();
  await expect(page.getByTestId('ilm-field-staged')).toHaveText(policy);
  await expect(page.getByTestId('pending-bar')).toContainText('1 pending change');
  // Nothing was written yet.
  expect(await settingOf(page, name)).toBeUndefined();

  await page.getByRole('button', { name: /Review and apply/ }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('index.lifecycle.name');
  await expect(dialog).toContainText(policy);
  await expect(dialog).toContainText('not set');
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(page.getByText(/Applied 1 change/)).toBeVisible();
  expect(await settingOf(page, name)).toBe(policy);
  await expect(page.getByTestId('ilm-field-current')).toHaveText(policy);

  // Remove it: the removal is staged, reviewed as a reset, and then the key is gone.
  await page.getByTestId('ilm-field-clear').click();
  await expect(page.getByTestId('ilm-field-staged')).toContainText('removal staged');
  await page.getByRole('button', { name: /Review and apply/ }).click();
  await expect(page.getByRole('dialog')).toContainText('default');
  await page.getByRole('dialog').getByRole('button', { name: /Apply change/ }).click();
  await expect(page.getByTestId('ilm-field-current')).toHaveText('none');
  expect(await settingOf(page, name)).toBeUndefined();
});

test('an unknown or invalid policy name is flagged, and undo drops the staged change', async ({ page }) => {
  await login(page);
  const name = await unmanagedIndex(page);
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(name)}`);
  await page.getByTestId('ilm-field-assign').click();
  const input = page.getByTestId('ilm-field-policy-input');
  await input.fill('no-such-policy-xyz');
  await expect(page.getByTestId('ilm-field-unknown')).toBeVisible();
  await page.getByTestId('ilm-field-stage').click();
  await expect(page.getByTestId('pending-bar')).toBeVisible();
  await page.getByTestId('ilm-field-undo').click();
  await expect(page.getByTestId('pending-bar')).toHaveCount(0);
  await input.fill('bad name with spaces');
  await expect(page.getByTestId('ilm-field-invalid')).toBeVisible();
  await expect(page.getByTestId('ilm-field-stage')).toBeDisabled();
});

test('Edit settings in the index detail leads from any section to the editor', async ({ page }) => {
  await login(page);
  const name = await unmanagedIndex(page);
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(name)}/shards`);
  await expect(page.getByRole('tab', { name: 'Shards' })).toHaveAttribute('aria-selected', 'true');
  await page.getByTestId('index-edit-settings').click();
  await expect(page.getByRole('tab', { name: 'Settings' })).toHaveAttribute('aria-selected', 'true');
  await expect(field(page)).toBeVisible();
  await expect(page.getByTestId('ilm-field-policy-input')).toBeFocused();
});
