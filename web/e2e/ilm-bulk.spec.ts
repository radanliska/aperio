import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The bulk ILM policy change on the mock (`--ilm-managed 60`): a filter of ILM > Indices, the
 * policy list ("move all from policy A"), and a data stream. Every run goes through the impact
 * preview (which indices, current policy to new policy, tiers, what is skipped) and an explicit
 * confirmation; the result lists each index; the template of a data stream can be updated with a
 * reviewed diff.
 */
interface IlmRow {
  index: string;
  managed: boolean;
  policy: string | null;
}

async function ilmRows(page: Page, query: string): Promise<IlmRow[]> {
  const r = await page.request.get(`./api/c/${CLUSTER}/ilm/indices?${query}&limit=500`);
  return ((await r.json()) as { rows: IlmRow[] }).rows;
}

async function policies(page: Page): Promise<string[]> {
  const r = await page.request.get(`./api/c/${CLUSTER}/ilm/policies?limit=500&sort=name`);
  return ((await r.json()) as { rows: { name: string }[] }).rows.map((p) => p.name);
}

test('a filtered set of unmanaged indices gets a policy after the preview', async ({ page }) => {
  await login(page);
  const free = (await ilmRows(page, 'only_unmanaged=true')).map((r) => r.index).filter((n) => !n.startsWith('.'));
  const target = free[0]!;
  const policy = (await policies(page))[0]!;
  await page.goto(`./#/c/${CLUSTER}/ilm/unmanaged`);
  await page.getByTestId('ilm-index-search').fill(target);
  await expect(page.getByTestId('ilm-index-count')).toContainText(/^1 (of [\d,]+ )?(index|indices)/);
  await page.getByTestId('ilm-bulk-open').click();

  // Step 1: choose; an unknown policy cannot be previewed.
  await expect(page.getByTestId('ilm-bulk-choose')).toBeVisible();
  const ok = page.getByTestId('confirm-ok');
  await expect(ok).toBeDisabled();
  await page.getByTestId('ilm-bulk-policy-input').fill('no-such-policy');
  await expect(page.getByTestId('ilm-bulk-unknown')).toBeVisible();
  await expect(ok).toBeDisabled();
  await page.getByTestId('ilm-bulk-policy-input').fill(policy);
  await page.getByTestId('ilm-bulk-policy-option').filter({ hasText: new RegExp(`^\\s*${policy}\\s*$`) }).click();
  await ok.click();

  // Step 2: the impact. Nothing has been written yet.
  const preview = page.getByTestId('ilm-bulk-preview');
  await expect(preview).toBeVisible();
  await expect(page.getByTestId('ilm-bulk-headline')).toContainText(`1 index`);
  await expect(page.getByTestId('ilm-bulk-sources')).toContainText('(none)');
  await expect(page.getByTestId('ilm-bulk-tiers')).toBeVisible();
  await expect(page.getByTestId('ilm-bulk-impact')).toBeVisible();
  await expect(page.getByTestId('ilm-bulk-sample')).toContainText(target);
  expect((await ilmRows(page, `q=${encodeURIComponent(target)}&only_managed=false`))[0]!.managed).toBe(false);

  // The preview tables sort by every column.
  await page.getByTestId('ilm-bulk-sample').getByRole('button', { name: 'Index' }).click();
  await expect(page.getByTestId('ilm-bulk-sample').locator('th[aria-sort="ascending"]')).toHaveCount(1);

  // Back keeps the dialog; Apply runs and reports.
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('op-summary')).toContainText('Changed 1 of 1');
  await page.getByTestId('op-close').click();
  const after = await ilmRows(page, `q=${encodeURIComponent(target)}&only_managed=false`);
  expect(after[0]).toMatchObject({ managed: true, policy });
});

test('all indices of a policy can lose it, with the data staying where it is', async ({ page }) => {
  await login(page);
  const managed = await ilmRows(page, 'only_managed=true');
  const victim = managed.find((r) => r.policy && !r.index.startsWith('.'))!.policy!;
  await page.goto(`./#/c/${CLUSTER}/ilm`);
  await page.getByTestId('ilm-policy-search').fill(victim);
  const row = page.getByRole('row').filter({ hasText: victim }).first();
  await row.getByTestId('ilm-policy-move').click();
  await page.getByTestId('ilm-bulk-mode-remove').check();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('ilm-bulk-preview')).toBeVisible();
  await expect(page.getByTestId('ilm-bulk-stays')).toBeVisible();
  await expect(page.getByTestId('ilm-bulk-warnings')).toContainText('never rolled over');
  // The destructive tone starts on Cancel: Back leaves everything as it was.
  await page.getByTestId('confirm-cancel').click();
  await expect(page.getByTestId('ilm-bulk-choose')).toBeVisible();
  await page.getByTestId('confirm-ok').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('op-summary')).toContainText(/Changed \d+ of \d+ indices/);
  await page.getByTestId('op-close').click();
  const left = (await ilmRows(page, `policy=${encodeURIComponent(victim)}`)).filter((r) => !r.index.startsWith('.'));
  expect(left).toHaveLength(0);
});

test('a data stream is changed through its backing indices and its template can be updated with a diff', async ({ page }) => {
  await login(page);
  const list = await page.request.get(`./api/c/${CLUSTER}/data-streams?limit=500`);
  const rows = ((await list.json()) as { rows: { name: string; template: string | null }[] }).rows;
  const stream = rows.find((r) => r.template === 'mock-ds')!;
  const policy = (await policies(page))[0]!;
  await page.goto(`./#/c/${CLUSTER}/datastreams/${encodeURIComponent(stream.name)}`);
  await page.getByTestId('ds-ilm-policy').click();
  await page.getByTestId('ilm-bulk-policy-input').fill(policy);
  await page.getByTestId('ilm-bulk-policy-option').filter({ hasText: new RegExp(`^\\s*${policy}\\s*$`) }).click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('ilm-bulk-preview')).toBeVisible();
  await expect(page.getByTestId('ilm-bulk-streams-note')).toContainText('template');
  await expect(page.getByTestId('ilm-bulk-streams')).toContainText(stream.name);

  // The template edit: the exact diff, the streams that share it, then the ordinary template write.
  await page.getByTestId('ilm-bulk-change-template').click();
  const review = page.getByTestId('ilm-template-review');
  await expect(review).toBeVisible();
  await expect(review.getByTestId('doc-diff')).toContainText('index.lifecycle.name');
  await expect(page.getByTestId('ilm-template-shared')).toContainText(stream.name);
  await page.getByTestId('confirm-ok').last().click();
  await expect(page.getByTestId('ilm-bulk-template-done')).toContainText('mock-ds');
  const t = await page.request.get(`./api/c/${CLUSTER}/templates/composable/mock-ds`);
  const body = (await t.json()) as { body: { template: { settings: Record<string, unknown> } } };
  expect(JSON.stringify(body.body.template.settings)).toContain(policy);

  // The manual way: a link to the template in the Templates editor.
  await expect(page.getByTestId('ilm-bulk-open-template').first()).toHaveAttribute('href', /#\/c\/mock\/templates\/composable%3Amock-ds|composable:mock-ds/);
});
