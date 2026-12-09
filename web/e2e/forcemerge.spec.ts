import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Force merge advisor (`#/c/<id>/forcemerge`, menu Tools): verdict chips with text, filters, the
 * pager, the thresholds in effect, the selection and the "Force merge selected" flow (the same
 * confirmation as on the Indices screen, max segments 1), and the ILM policies view with its findings and
 * snippets. Scripts/e2e.sh group `forcemerge` starts a mock with 2,000 indices (the mock
 * has a few fragmented indices at fixed places: 14 segments per shard, a quarter of the documents
 * deleted) and two servers: the default thresholds, and one with `[force_merge]` lowered so that the
 * mock's cold-tier policy (no forcemerge action) shows `segments_pile_up`.
 * The tests share the mock (the merge in the last advice test changes nothing visible) and run in order.
 */
test.describe.configure({ mode: 'serial' });

const ILM_URL = process.env['APERIO_E2E_ILM_URL'] ?? '';

/** The fragmented mock index used for the selection flow: recommended with the default thresholds. */
const FRAGMENTED = 'metrics-system-files-2026.10.17';

async function openAdvisor(page: Page, sub: 'indices' | 'ilm' = 'indices'): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Force merge advisor');
  await expect(page.getByTestId('forcemerge-view')).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/forcemerge$`));
  if (sub === 'ilm') await page.getByTestId('fm-sub-ilm').click();
  else await expect(page.getByTestId('fm-table')).toBeVisible();
}

const rows = (page: Page) => page.getByTestId('fm-row');
const verdicts = async (page: Page) => [...new Set(await rows(page).evaluateAll((trs) => trs.map((r) => (r as HTMLElement).dataset['verdict'] ?? '')))];

test('verdict chips, summary, and a verdict with text on every row', async ({ page }) => {
  await openAdvisor(page);
  await expect(page.getByRole('navigation', { name: 'Force merge advisor sections' }).getByRole('link')).toHaveText(['Indices', 'ILM policies']);
  const filters = page.getByRole('group', { name: 'Filter by verdict' });
  await expect(filters.getByRole('button')).toHaveText(['All', 'Recommended', 'Optional', 'Not useful', 'Do not (write index)', 'Skipped']);
  await expect(page.getByTestId('fm-filter-all')).toHaveAttribute('aria-pressed', 'true');

  await expect(page.getByTestId('fm-summary')).toContainText(/[\d,]+ indices, [\d,]+ candidates for a merge\./);
  await expect(page.getByTestId('fm-summary')).toContainText(/\d+ of [\d,]+ candidates analyzed on this page\./);
  await expect(page.locator('span.when').first()).toContainText('Checked');

  // every row carries its verdict as words (the symbol and the color are never the only signal)
  const n = await rows(page).count();
  expect(n).toBeGreaterThan(10);
  const texts = await rows(page).locator('.verdict').allInnerTexts();
  for (const t of texts) expect(t).toMatch(/(Recommended|Optional|Not useful|Do not \(write index\)|Skipped)$/);
  // the reasons are sentences in the last column
  await expect(rows(page).first().locator('td.why li').first()).not.toBeEmpty();
  // a row not worth merging cannot be selected, with the reason in the tooltip
  const notUseful = page.locator('[data-testid="fm-row"][data-verdict="not_useful"]').first();
  await expect(notUseful.getByRole('checkbox')).toBeDisabled();
  expect(await notUseful.getByRole('checkbox').getAttribute('title')).toBe('A merge is not advised for this index');
});

test('the filters narrow the list by verdict and by name', async ({ page }) => {
  await openAdvisor(page);
  await page.getByTestId('fm-filter-skipped').click();
  await expect(page.getByTestId('fm-filter-skipped')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(() => verdicts(page)).toEqual(['skipped']);
  await expect(rows(page).first().locator('.verdict')).toContainText('Skipped');

  await page.getByTestId('fm-filter-do_not_write_index').click();
  await expect.poll(() => verdicts(page)).toEqual(['do_not_write_index']);
  await expect(rows(page).first().locator('.verdict')).toContainText('Do not (write index)');
  await expect(rows(page).first().locator('td.why')).toContainText(/written to|write index/i);

  // a verdict nobody has on this page: the empty state
  await page.getByTestId('fm-filter-optional').click();
  await expect(page.getByTestId('fm-empty')).toHaveText('No index matches.');

  // a name filter (typed, applied after a short pause) finds the fragmented index, which is recommended
  await page.getByTestId('fm-filter-all').click();
  await page.getByTestId('fm-q').fill(FRAGMENTED);
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page).first()).toContainText(FRAGMENTED);
  await expect(rows(page).first()).toHaveAttribute('data-verdict', 'recommended');
  await expect(rows(page).first().locator('.verdict')).toContainText('Recommended');
  await expect(rows(page).first().locator('td.why')).toContainText(/segments/i);
  await expect(page.getByTestId('fm-range')).toHaveText('1–1 of 1');
  await page.getByTestId('fm-filter-recommended').click();
  await expect(rows(page)).toHaveCount(1);
  await page.getByTestId('fm-filter-skipped').click();
  await expect(page.getByTestId('fm-empty')).toBeVisible();
  await page.getByTestId('fm-filter-all').click();
  await page.getByTestId('fm-q').fill('');
  await expect(rows(page).nth(5)).toBeVisible();
});

test('the pager walks through the pages and the thresholds in effect can be opened', async ({ page }) => {
  await openAdvisor(page);
  const range = page.getByTestId('fm-range');
  await expect(range).toHaveText(/^1–50 of [\d,]+$/);
  const total = /of ([\d,]+)$/.exec(await range.innerText())![1]!;
  const prev = page.getByRole('button', { name: 'Previous', exact: true });
  const next = page.getByRole('button', { name: 'Next', exact: true });
  await expect(prev).toBeDisabled();
  const firstName = await rows(page).first().locator('.mono').innerText();
  await next.click();
  await expect(range).toHaveText(`51–100 of ${total}`);
  await expect(prev).toBeEnabled();
  await expect(rows(page).first().locator('.mono')).not.toHaveText(firstName);
  await prev.click();
  await expect(range).toHaveText(`1–50 of ${total}`);
  await expect(rows(page).first().locator('.mono')).toHaveText(firstName);

  const thresholds = page.locator('details.thresholds');
  await expect(thresholds).not.toHaveAttribute('open', '');
  await thresholds.locator('summary').click();
  await expect(thresholds).toHaveAttribute('open', '');
  await expect(thresholds.locator('li')).toHaveText([
    'At least 5 segments per shard on average',
    'At least 10 % deleted documents',
    'Older than 2 days since rollover or creation',
    'Deleted in more than 7 days',
    'Primary shards of at least 1 GB',
    'Segments are read for at most 100 indices per request',
  ]);
  await expect(thresholds).toContainText('[force_merge] section of the configuration file');
});

test('select the recommended index and open the confirmation with max segments 1; Escape sends nothing, confirming merges', async ({ page }) => {
  await openAdvisor(page);
  const writes: string[] = [];
  page.on('request', (r) => {
    if (r.method() !== 'GET' && r.url().includes('/api/c/')) writes.push(`${r.method()} ${new URL(r.url()).pathname}`);
  });
  await page.getByTestId('fm-q').fill(FRAGMENTED);
  await expect(rows(page)).toHaveCount(1);
  const run = page.getByTestId('fm-run');
  await expect(page.getByTestId('fm-selbar')).toContainText('0 selected');
  await expect(run).toBeDisabled();
  await page.getByTestId('fm-select-recommended').click();
  await expect(page.getByTestId('fm-selbar')).toContainText('1 selected');
  await expect(rows(page).first().getByRole('checkbox')).toBeChecked();
  await expect(run).toBeEnabled();

  await run.click();
  const dlg = page.getByTestId('confirm-dialog');
  await expect(dlg).toContainText('Force merge');
  await expect(dlg.getByTestId('confirm-names')).toContainText(FRAGMENTED);
  await expect(dlg.getByLabel('Max number of segments')).toHaveValue('1');
  await page.keyboard.press('Escape');
  await expect(dlg).toBeHidden();
  expect(writes).toEqual([]);
  await expect(page.getByTestId('fm-selbar')).toContainText('1 selected'); // the selection stays

  await run.click();
  await expect(dlg.getByLabel('Max number of segments')).toHaveValue('1');
  await dlg.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('op-summary')).toContainText('Force merged 1 of 1 index.');
  expect(writes.some((w) => w.includes('/indices/ops'))).toBe(true);
  await page.getByTestId('op-close').click();
  // clearing the selection works as well
  await page.getByRole('button', { name: 'Clear selection' }).click();
  await expect(page.getByTestId('fm-selbar')).toContainText('0 selected');
});

test('ILM policies: the policies with a forcemerge action and no findings with the default thresholds', async ({ page }) => {
  await openAdvisor(page, 'ilm');
  const panel = page.getByTestId('fm-ilm');
  await expect(panel).toContainText(/\d+ of \d+ policies have a forcemerge action\./);
  await expect(page.getByTestId('fm-ilm-none')).toHaveText('No problem found in the forcemerge actions of the policies.');
  const list = panel.getByRole('region', { name: 'Policies with a forcemerge action' });
  await expect(list).toContainText('ap-hot-warm-delete: forcemerge in warm.');
  await expect(list).toContainText(/Used by \d+ indices and \d+ data streams/);
  await expect(list.getByRole('link', { name: 'Open ILM' })).toHaveAttribute('href', `#/c/${CLUSTER}/ilm`);
  await page.getByTestId('fm-sub-indices').click();
  await expect(page.getByTestId('fm-table')).toBeVisible();
});

test('running force merges: one row per index with a phase and segments, every column sortable, no overall percent', async ({ page }) => {
  // The mock keeps one force merge running (its figures cycle: merging segments, the final merge, a short wait).
  await openAdvisor(page);
  const monitor = page.getByTestId('fm-running');
  await expect(monitor.getByRole('heading', { name: 'Running force merges' })).toBeVisible();
  const rows = page.getByTestId('fm-running-row');
  await expect(rows.first()).toBeVisible();
  await expect(page.getByTestId('fm-running-summary')).toContainText(/being force merged/);
  const first = rows.first();
  await expect(first.locator('.phase')).toHaveText(/Preparing|Final merge|Waiting|Not running any more/);
  await expect(first).toContainText(/\d+ segments?/);
  await expect(first).toContainText(/target 1 per shard/);
  // Only the final merge shows an output, and then in words with the bytes, never as 100 %.
  const output = first.locator('td').nth(3);
  await expect(output).toHaveText(/(\u2014|No output reported yet|Watching started after the merge began|(\d+|<1) % written \(.+ of .+ read\))\s*$/);
  expect(await monitor.innerText()).not.toMatch(/\b100 %/);
  // Every column sorts on the server: the header says so and the table stays intact.
  for (const key of ['index', 'phase', 'segments', 'merges', 'output', 'running']) {
    const th = monitor.locator(`th:has(button[data-sort-key="${key}"])`);
    await th.locator(`button[data-sort-key="${key}"]`).click();
    await expect(th).not.toHaveAttribute('aria-sort', 'none');
    await expect(rows.first()).toBeVisible();
  }
  // The explanations are hints.
  await monitor.getByRole('button', { name: 'About the output of the final merge' }).focus();
  await expect(page.getByRole('tooltip').filter({ hasText: 'not linear in time' })).toBeVisible();
});

test('the Force merge preset of the running tasks shows the monitor above the task list', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Performance');
  await page.getByTestId('sub-tasks').click();
  await expect(page.getByTestId('tasks-panel')).toBeVisible();
  await expect(page.getByTestId('fm-running')).toHaveCount(0);
  await page.getByTestId('preset-merge').click();
  await expect(page.getByTestId('fm-running')).toBeVisible();
  await expect(page.getByTestId('fm-running-row').first()).toBeVisible();
  await expect(page.getByTestId('tasks-row').first()).toContainText('forcemerge');
  await page.getByTestId('preset-all').click();
  await expect(page.getByTestId('fm-running')).toHaveCount(0);
});

test.describe('ILM findings', () => {
  test.skip(!ILM_URL, 'needs the server with lowered [force_merge] thresholds');
  test.use({ baseURL: ILM_URL || undefined });

  test('a policy without a forcemerge action whose indices pile up segments gets a finding with a snippet to copy', async ({ page, context, browserName }) => {
    test.skip(browserName !== 'chromium', 'Browser limitation: only Chromium can grant the clipboard-read permission, so the copied text cannot be read back.');
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await openAdvisor(page, 'ilm');
    const findings = page.getByTestId('fm-ilm-finding');
    await expect(findings.first()).toBeVisible();
    const f = findings.filter({ hasText: 'ap-cold-tier' });
    await expect(f).toHaveCount(1);
    await expect(f).toContainText('Policy ap-cold-tier has no forcemerge action');
    await expect(f).toContainText('pile up segments');
    await expect(f).toContainText('Add a forcemerge action to the warm phase.');
    await expect(f.locator('.badge')).toHaveText('Info');
    await expect(f).toContainText(/Used by \d+ indices and 0 data streams\./);
    await expect(f).toContainText('Add this warm phase to the policy');
    const snippet = f.locator('pre');
    await expect(snippet).toContainText('forcemerge');
    await expect(snippet).toContainText('max_num_segments');
    expect(await snippet.innerText()).not.toContain('best_compression');
    // the codec option adds the compression setting to every snippet
    await page.getByTestId('fm-codec').check();
    await expect(snippet).toContainText('best_compression');
    await f.getByRole('button', { name: 'Copy' }).click();
    await expect(f.getByText('Copied.')).toBeVisible();
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(await snippet.innerText());
    await page.getByTestId('fm-codec').uncheck();
    await expect(snippet).not.toContainText('best_compression');
    await expect(page.getByTestId('fm-ilm-none')).toHaveCount(0);
  });
});
