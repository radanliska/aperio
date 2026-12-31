import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * Roll over and delete of a data stream on the mock (`POST {stream}/_rollover` with dry run and
 * conditions, `DELETE _data_stream/{name}`): the buttons of the list row and of the detail header,
 * the confirmation that names the write index and generation, the dry run that changes nothing,
 * the result, and the delete that needs the stream name typed.
 */
interface Stream {
  name: string;
  generation: number;
  indices: number;
}

async function streams(page: Page): Promise<Stream[]> {
  const r = await page.request.get(`./api/c/${CLUSTER}/data-streams?limit=500`);
  return ((await r.json()) as { rows: Stream[] }).rows;
}

async function stream(page: Page, name: string): Promise<Stream | undefined> {
  return (await streams(page)).find((s) => s.name === name);
}

async function openList(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  await expect(page.getByTestId('ds-open').first()).toBeVisible();
}

async function rowOf(page: Page, name: string) {
  await page.getByTestId('ds-search').fill(name);
  const row = page.getByRole('row').filter({ has: page.getByRole('link', { name, exact: true }) });
  await expect(row).toHaveCount(1);
  return row;
}

test('a dry run previews the rollover, the real one adds the next generation', async ({ page }) => {
  await openList(page);
  const target = (await streams(page)).find((s) => !s.name.startsWith('.'))!;
  const row = await rowOf(page, target.name);
  await row.getByTestId('ds-rollover').click();
  const dialog = page.getByTestId('ds-rollover-dialog');
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId('ds-rollover-generation')).toHaveText(String(target.generation));
  await expect(page.getByTestId('ds-rollover-write-index')).toContainText('.ds-');

  // A bad condition is refused before anything is sent.
  await page.getByText('Only roll over if').click();
  await page.getByTestId('ds-rollover-max-age').fill('soon');
  await expect(page.getByTestId('ds-rollover-problem')).toBeVisible();
  await expect(page.getByTestId('confirm-ok')).toBeDisabled();
  await page.getByTestId('ds-rollover-max-age').fill('');

  await page.getByTestId('ds-rollover-preview').click();
  const preview = page.getByTestId('ds-rollover-preview-result');
  await expect(preview).toContainText('Dry run');
  await expect(preview).toContainText('Nothing was changed');
  expect((await stream(page, target.name))!.generation).toBe(target.generation);

  await page.getByTestId('confirm-ok').click();
  const result = page.getByTestId('ds-rollover-result');
  await expect(result).toBeVisible();
  await expect(result).toHaveAttribute('data-rolled', 'true');
  await expect(page.getByTestId('ds-rollover-old')).toContainText('.ds-');
  await expect(page.getByTestId('ds-rollover-new')).toContainText('.ds-');
  expect((await stream(page, target.name))!.generation).toBe(target.generation + 1);
  await page.getByTestId('confirm-cancel').click();
  await expect(result).toBeHidden();
});

test('a condition that is not met leaves the stream alone and the detail header has the same buttons', async ({ page }) => {
  await openList(page);
  const target = (await streams(page)).filter((s) => !s.name.startsWith('.'))[1]!;
  await page.goto(`./#/c/${CLUSTER}/datastreams/${encodeURIComponent(target.name)}`);
  await expect(page.getByTestId('ds-detail')).toBeVisible();
  for (const id of ['ds-assign', 'ds-ilm-policy', 'ds-rollover', 'ds-delete']) await expect(page.getByTestId(id)).toBeVisible();
  await page.getByTestId('ds-rollover').click();
  await page.getByText('Only roll over if').click();
  await page.getByTestId('ds-rollover-max-docs').fill('1000000000000');
  await page.getByTestId('confirm-ok').click();
  const result = page.getByTestId('ds-rollover-result');
  await expect(result).toHaveAttribute('data-rolled', 'false');
  await expect(page.getByTestId('ds-rollover-conditions')).toContainText('max_docs');
  await expect(page.getByTestId('ds-rollover-conditions')).toContainText('not met');
  expect((await stream(page, target.name))!.generation).toBe(target.generation);
});

test('delete needs the typed name, removes the stream with its backing indices, and a wildcard is refused', async ({ page }) => {
  await openList(page);
  const all = (await streams(page)).filter((s) => !s.name.startsWith('.'));
  const target = all[all.length - 1]!;
  const row = await rowOf(page, target.name);
  await row.getByTestId('ds-delete').click();
  await expect(page.getByTestId('ds-delete-warning')).toContainText('ALL of its backing indices');
  await expect(page.getByTestId('ds-delete-counts')).toContainText(`${target.indices} backing`);
  const ok = page.getByTestId('confirm-ok');
  await expect(ok).toBeDisabled();
  await page.getByTestId('confirm-phrase').fill(target.name.slice(0, -1));
  await expect(ok).toBeDisabled();
  await page.getByTestId('confirm-phrase').fill(target.name);
  await expect(ok).toBeEnabled();
  await ok.click();
  await expect(page.getByTestId('ds-delete-warning')).toBeHidden();
  await expect.poll(async () => await stream(page, target.name)).toBeUndefined();

  // The API refuses wildcards and lists.
  const bad = await page.request.delete(`./api/c/${CLUSTER}/data-streams/logs-*`, { headers: { 'X-Requested-With': 'aperio' } });
  expect(bad.status()).toBe(400);
});
