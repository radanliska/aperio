import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * "Assign indices" of a data stream on the mock (`_data_stream/_modify` is served): the picker
 * (server-side search, no hidden index, none that already backs a stream), the review that lists
 * exactly which indices will be added, the option that applies the stream's ILM policy (on by
 * default, off with a reason for a stream without a policy), the report of a partial failure,
 * and the stream that really holds the indices afterwards. The tests share one mock and run in
 * order; they pick streams by what the API says, not by name.
 */
interface StreamRow {
  name: string;
  ilm_policy: string | null;
  indices: number;
}

async function streams(page: Page): Promise<StreamRow[]> {
  const r = await page.request.get(`./api/c/${CLUSTER}/data-streams?limit=500`);
  return ((await r.json()) as { rows: StreamRow[] }).rows;
}

async function openList(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  await expect(page.getByTestId('ds-open').first()).toBeVisible();
}

/** Filters the list to one stream and opens its assign dialog. */
async function openDialog(page: Page, name: string): Promise<void> {
  await page.getByTestId('ds-search').fill(name);
  const row = page.getByRole('row').filter({ has: page.getByRole('link', { name, exact: true }) });
  await expect(row).toHaveCount(1);
  await row.getByTestId('ds-assign').click();
  await expect(page.getByTestId('ds-assign-dialog')).toBeVisible();
  await expect(page.getByTestId('ds-assign-candidate').first()).toBeVisible();
}

async function pick(page: Page, n: number): Promise<string[]> {
  const names: string[] = [];
  for (let i = 0; i < n; i++) {
    const cand = page.locator('.cand').nth(i);
    names.push((await cand.locator('.name').innerText()).trim());
    await cand.getByRole('checkbox').check();
  }
  return names;
}

test('the picker offers visible indices only, searches on the server, and keeps the selection', async ({ page }) => {
  await openList(page);
  const withPolicy = (await streams(page)).find((s) => s.ilm_policy !== null)!;
  await openDialog(page, withPolicy.name);
  const dialog = page.getByTestId('ds-assign-dialog');
  // No hidden index and no backing index of any stream is ever offered.
  const shown = await page.locator('.cand .name').allInnerTexts();
  expect(shown.length).toBeGreaterThan(5);
  expect(shown.some((n) => n.startsWith('.'))).toBe(false);
  await expect(page.getByTestId('ds-assign-count')).toContainText(/of [\d,]+ matching/);

  const first = await pick(page, 2);
  await expect(page.getByTestId('ds-assign-selected')).toContainText('2 selected');
  // A search replaces the list but not the selection.
  await page.getByTestId('ds-assign-search').fill('zzz-no-such-index');
  await expect(page.getByTestId('ds-assign-none')).toBeVisible();
  await expect(page.getByTestId('ds-assign-selected')).toContainText('2 selected');
  await page.getByTestId('ds-assign-search').fill('.ds-');
  await expect(page.getByTestId('ds-assign-none')).toBeVisible();
  await page.getByTestId('ds-assign-search').fill('');
  await expect(page.getByTestId('ds-assign-candidate').first()).toBeVisible();
  // "Show more" asks the server for a longer window.
  const before = await page.getByTestId('ds-assign-candidate').count();
  await page.getByTestId('ds-assign-more').click();
  await expect.poll(async () => page.getByTestId('ds-assign-candidate').count()).toBeGreaterThan(before);
  await expect(dialog.getByText(first[0]!).first()).toBeVisible();

  // The policy option is on by default and says what it does and does not do.
  await expect(page.getByTestId('ds-assign-policy')).toBeChecked();
  await expect(dialog).toContainText(withPolicy.ilm_policy!);
  await expect(page.getByTestId('ds-assign-policy-note')).toContainText('index template');
  await expect(page.getByTestId('ds-assign-policy-note')).toContainText('only new backing indices');
  await page.screenshot({ path: 'e2e/screenshots/ds-assign-pick.png' });
  await page.getByTestId('confirm-cancel').click();
  await expect(page.getByTestId('ds-assign-dialog')).toHaveCount(0);
});

test('the review lists exactly the chosen indices; adding them changes the stream and applies the policy', async ({ page }) => {
  await openList(page);
  const all = await streams(page);
  const withPolicy = all.find((s) => s.ilm_policy !== null)!;
  await openDialog(page, withPolicy.name);
  const chosen = await pick(page, 2);
  await page.getByTestId('confirm-ok').click();
  const review = page.getByTestId('ds-assign-review');
  await expect(review).toBeVisible();
  const listed = await page.getByTestId('ds-assign-review-list').locator('li').allInnerTexts();
  expect(listed.map((t) => t.trim()).sort()).toEqual([...chosen].sort());
  await expect(review).toContainText(`The ILM policy ${withPolicy.ilm_policy} will be written`);
  await page.screenshot({ path: 'e2e/screenshots/ds-assign-review.png' });

  // Back keeps the selection; then go on and add.
  await page.getByTestId('confirm-cancel').click();
  await expect(page.getByTestId('ds-assign-selected')).toContainText('2 selected');
  await page.getByTestId('confirm-ok').click();
  await page.getByTestId('confirm-ok').click();
  const result = page.getByTestId('ds-assign-result');
  await expect(result).toHaveAttribute('data-tone', 'ok');
  await expect(page.getByTestId('ds-assign-headline')).toContainText(`2 indices were added to ${withPolicy.name}`);
  await expect(page.getByTestId('ds-assign-headline')).toContainText(`the policy ${withPolicy.ilm_policy} was applied to 2 indices`);
  await page.screenshot({ path: 'e2e/screenshots/ds-assign-result.png' });
  await page.getByTestId('confirm-cancel').click();

  // The list shows the new count; the stream and the index detail know the indices.
  const listRow = page.getByRole('row').filter({ has: page.getByRole('link', { name: withPolicy.name, exact: true }) });
  await expect(listRow).toContainText(String(withPolicy.indices + 2));
  const after = (await streams(page)).find((s) => s.name === withPolicy.name)!;
  expect(after.indices).toBe(withPolicy.indices + 2);
  await listRow.getByRole('link', { name: withPolicy.name, exact: true }).click();
  for (const n of chosen) await expect(page.getByTestId('ds-backing').getByText(n, { exact: true })).toBeVisible();
  const r = await page.request.get(`./api/c/${CLUSTER}/indices/${encodeURIComponent(chosen[0]!)}?sections=settings`);
  const detail = (await r.json()) as { data_stream: string; settings: { data: { settings: Record<string, string> } } };
  expect(detail.data_stream).toBe(withPolicy.name);
  expect(detail.settings.data.settings['index.lifecycle.name']).toBe(withPolicy.ilm_policy);

  // They are no candidates any more, in this or in any other stream.
  await page.getByTestId('ds-assign').click();
  await page.getByTestId('ds-assign-search').fill(chosen[0]!);
  await expect(page.getByTestId('ds-assign-none')).toBeVisible();
});

test('a stream without a policy cannot apply one, and says why', async ({ page }) => {
  await openList(page);
  const plain = (await streams(page)).find((s) => s.ilm_policy === null)!;
  await openDialog(page, plain.name);
  await expect(page.getByTestId('ds-assign-policy')).toBeDisabled();
  await expect(page.getByTestId('ds-assign-policy')).not.toBeChecked();
  await expect(page.getByTestId('ds-assign-policy-why')).toContainText('no ILM policy');
  await pick(page, 1);
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('ds-assign-review')).toContainText('Their settings are not changed.');
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('ds-assign-result')).toHaveAttribute('data-tone', 'ok');
  await expect(page.getByTestId('ds-assign-headline')).not.toContainText('policy');
});

test('the detail has the action too, and a partial failure is reported index by index', async ({ page }) => {
  await openList(page);
  const withPolicy = (await streams(page)).filter((s) => s.ilm_policy !== null)[1]!;
  await page.goto(`./#/c/${CLUSTER}/datastreams/${encodeURIComponent(withPolicy.name)}`);
  await expect(page.getByTestId('ds-detail')).toBeVisible();
  // The server answers as it would for one refused index (a canned answer: the mock accepts all).
  await page.route(`**/api/c/${CLUSTER}/data-streams/*/assign`, async (route) => {
    const body = route.request().postDataJSON() as { indices: string[] };
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        stream: withPolicy.name,
        policy: withPolicy.ilm_policy,
        added: 1,
        failed: 1,
        policy_failed: 1,
        results: [
          { index: body.indices[0], added: true, add_error: null, policy_applied: false, policy_error: { status: 403, reason: 'missing manage_ilm' } },
          { index: body.indices[1], added: false, add_error: { status: 400, reason: 'field @timestamp is missing' }, policy_applied: false, policy_error: null },
        ],
      }),
    });
  });
  await page.getByTestId('ds-assign').click();
  await expect(page.getByTestId('ds-assign-candidate').first()).toBeVisible();
  const chosen = await pick(page, 2);
  await page.getByTestId('confirm-ok').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('ds-assign-result')).toHaveAttribute('data-tone', 'partial');
  await expect(page.getByTestId('ds-assign-failed')).toContainText(chosen[1]!);
  await expect(page.getByTestId('ds-assign-failed')).toContainText('field @timestamp is missing');
  await expect(page.getByTestId('ds-assign-policy-failed')).toContainText(chosen[0]!);
  await expect(page.getByTestId('ds-assign-policy-failed')).toContainText('missing manage_ilm');
  await expect(page.getByTestId('ds-assign-added')).toContainText(chosen[0]!);
  await page.screenshot({ path: 'e2e/screenshots/ds-assign-partial.png' });
});
