import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, counts, login } from './helpers';
import { matrixState, waitMatrix } from './overviewhelpers';

/**
 * The clickable counters of the summary strip (backlog item 7) against the 50k index / 200 node mock
 * started with `--relocating 300 --planned 400` (scripts/e2e.sh group `summary-strip`). Read only.
 */
const strip = (page: Page, key: string) => page.getByTestId(`strip-${key}`);
const chip = (page: Page, state: string) => page.getByTestId(`shard-chip-${state}`);
const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });
const num = (s: string) => Number(s.replace(/,/g, ''));

async function apiMatched(page: Page, params: string): Promise<number> {
  const r = await page.request.get(`./api/c/${CLUSTER}/overview?limit=1&${params}`);
  return ((await r.json()) as { matched: number }).matched;
}

test('the counters are links with labels; shards and primaries stay text', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(strip(page, 'unassigned')).toBeVisible();
  const n = num(await strip(page, 'unassigned').locator('.v').innerText());
  expect(n).toBeGreaterThan(0);
  await expect(strip(page, 'unassigned')).toHaveAttribute('aria-label', `Show ${n.toLocaleString('en-US')} unassigned shards in the overview`);
  await expect(strip(page, 'unassigned')).toHaveAttribute('href', `#/c/${CLUSTER}/grid`);
  await expect(page.getByTestId('summary-strip').locator('a')).toHaveCount(6);
  // keyboard: focus ring + Enter
  await strip(page, 'relocating').focus();
  await expect(strip(page, 'relocating')).toBeFocused();
  await shot(page, 'summary-strip-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await strip(page, 'nodes').hover();
  await shot(page, 'summary-strip-dark');
  await page.emulateMedia({ colorScheme: 'light' });
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/relocating`));
});

test('unassigned and initializing open the overview with exactly that state, once', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await expect.poll(async () => (await counts(page)).total).toBeGreaterThan(49_000);
  const total = (await counts(page)).total;

  for (const st of ['unassigned', 'initializing']) {
    const requests: string[] = [];
    const onReq = (r: { url(): string }) => {
      if (r.url().includes('/overview')) requests.push(r.url());
    };
    await page.goto(`./#/c/${CLUSTER}/indices`);
    await page.getByTestId('summary-strip').waitFor();
    page.on('request', onReq);
    await strip(page, st).click();
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/grid`));
    // the mock has no initializing shards: the overview then shows its empty state
    const expected = await apiMatched(page, `shard_state=${st}`);
    if (expected > 0) await waitMatrix(page);
    else await expect(page.getByTestId('matrix-summary')).toContainText('0');
    page.off('request', onReq);
    await expect(chip(page, st)).toHaveAttribute('aria-pressed', 'true');
    for (const other of ['unassigned', 'relocating', 'initializing'].filter((s) => s !== st)) {
      await expect(chip(page, other)).toHaveAttribute('aria-pressed', 'false');
    }
    if (expected > 0) {
      const matched = (await matrixState(page)).matched ?? 0;
      expect(matched).toBeLessThan(total);
      expect(matched).toBe(expected);
    } else {
      await expect(page.getByTestId('index-card')).toHaveCount(0);
    }
    // no flash of unfiltered data: no overview request without the preset
    expect(requests.filter((u) => !u.includes(`shard_state=${st}`))).toEqual([]);
  }
  await page.getByTestId('reset-filters').click();
});

test('relocating, nodes, indices and closed jump to their tabs', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(strip(page, 'relocating')).toBeVisible();
  const reloc = num(await strip(page, 'relocating').locator('.v').innerText());
  expect(reloc).toBe(300);
  await strip(page, 'relocating').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/relocating`));
  await expect(page.getByTestId('reloc-moving')).toHaveText(String(reloc));

  // nodes: leaves a name/role filter behind? It must be cleared.
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await page.getByPlaceholder(/filter/i).first().fill('zzz-no-node');
  await expect.poll(async () => (await counts(page)).matched).toBe(0);
  await strip(page, 'nodes').click();
  await expect.poll(async () => (await counts(page)).matched).toBe(200);

  await strip(page, 'closed').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/indices`));
  await expect(page.getByRole('group', { name: 'Status filter' }).getByRole('button', { name: 'close' })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('group', { name: 'Status filter' }).getByRole('button', { name: 'open' })).toHaveAttribute('aria-pressed', 'false');

  await strip(page, 'indices').click();
  await expect(page.getByRole('group', { name: 'Status filter' }).getByRole('button', { name: 'close' })).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(async () => (await counts(page)).total).toBeGreaterThan(49_000);
});

test('the strip shows the data size: primaries and total with replicas, with hints, not clickable', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await expect(strip(page, 'data-primaries')).toBeVisible();
  const r = await page.request.get(`./api/c/${CLUSTER}/summary`);
  const s = (await r.json()) as { store_bytes_primaries: number; store_bytes_total: number };
  expect(s.store_bytes_primaries).toBeGreaterThan(0);
  expect(s.store_bytes_total).toBeGreaterThan(s.store_bytes_primaries);
  await expect(strip(page, 'data-primaries')).toContainText('Primary data');
  await expect(strip(page, 'data-total')).toContainText('Total data (with replicas)');
  await expect(strip(page, 'data-primaries').locator('.v')).toHaveText(/^\d+(\.\d+)? (KB|MB|GB|TB|PB)$/);
  await expect(strip(page, 'data-primaries')).toHaveAttribute('title', `${s.store_bytes_primaries.toLocaleString('en-US')} bytes`);
  // not links: still six counters that are links
  await expect(page.getByTestId('summary-strip').locator('a')).toHaveCount(6);
  await expect(strip(page, 'data-total').locator('a')).toHaveCount(0);

  await strip(page, 'data-total').getByTestId('hint').focus();
  await expect(strip(page, 'data-total').getByTestId('hint-text')).toContainText('Closed indices have no size and are not included');
  await expect(strip(page, 'data-total').getByTestId('hint-text')).toContainText('every replica copy');
  await shot(page, 'summary-data-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'summary-data-dark');
  await page.emulateMedia({ colorScheme: 'light' });
  // narrow screen: the strip wraps, nothing overflows horizontally
  await page.setViewportSize({ width: 420, height: 800 });
  await expect(strip(page, 'data-total')).toBeVisible();
  // (the strip itself, the rest of the page is not part of this item)
  expect(await page.getByTestId('summary-strip').evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
  await shot(page, 'summary-data-narrow');
});
