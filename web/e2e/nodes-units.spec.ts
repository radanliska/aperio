import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, counts, login, waitForRows } from './helpers';

/**
 * Nodes tab: the Percent | Absolute switch (backlog item 11) against the synthetic 200-node mock.
 * Read only. Screenshots in light and dark go to e2e/screenshots/nodes-units-*.png.
 */
const units = (page: Page, which: 'percent' | 'absolute') => page.locator(`[data-testid="nodes-units"] [data-units="${which}"]`);
const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });
/** Text of the named figure column (Heap, RAM, CPU, Disk) of the first loaded rows; the column is found by its header, as the columns shift with the zone and rate columns. */
const colIndex = async (page: Page, label: string) => {
  const heads = (await page.getByRole('columnheader').allInnerTexts()).map((t) => t.replace(/[▲▼]/g, '').trim().toLowerCase());
  const col = heads.indexOf(label.toLowerCase());
  expect(col, `column ${label} in ${JSON.stringify(heads)}`).toBeGreaterThan(-1);
  return col;
};
const cellTexts = async (page: Page, label: string) => {
  const col = await colIndex(page, label);
  return page.locator('.body [role="row"]').evaluateAll(
    (rows, c) => rows.slice(0, 12).map((r) => (r.querySelectorAll('.cell')[c] as HTMLElement | undefined)?.innerText.trim() ?? ''),
    col,
  );
};

const HEAP = 'Heap';
const RAM = 'RAM';
const CPU = 'CPU';
const DISK = 'Disk';

test('percent by default, absolute figures after the switch, remembered, bars and sorting stay', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await waitForRows(page);
  await expect(units(page, 'percent')).toBeChecked();
  await expect(units(page, 'absolute')).not.toBeChecked();
  expect((await counts(page)).total).toBe(200);
  for (const col of [HEAP, RAM, CPU, DISK]) {
    for (const t of await cellTexts(page, col)) expect(t).toMatch(/^\d+%$/);
  }
  await shot(page, 'nodes-units-percent-light');

  // Absolute: "3.2 / 8 GB" for heap, RAM and disk, "1.2 of 4 cores" for the CPU.
  await units(page, 'absolute').check();
  await expect(units(page, 'absolute')).toBeChecked();
  await waitForRows(page);
  for (const col of [HEAP, RAM, DISK]) {
    const texts = await cellTexts(page, col);
    expect(texts.length).toBeGreaterThan(5);
    for (const t of texts) expect(t).toMatch(/^[\d.]+ \/ [\d.]+ (B|KB|MB|GB|TB)$/);
  }
  for (const t of await cellTexts(page, CPU)) expect(t).toMatch(/^[\d.]+ of \d+ cores?$/);
  // The bars are still there.
  expect(await page.locator('.body [role="row"] .pct .bar').count()).toBeGreaterThan(20);
  await shot(page, 'nodes-units-absolute-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'nodes-units-absolute-dark');
  await units(page, 'percent').check();
  await shot(page, 'nodes-units-percent-dark');
  await units(page, 'absolute').check();
  await page.emulateMedia({ colorScheme: 'light' });

  // The numbers agree with the API: first row of the default (name) order.
  const first = await page.request.get(`./api/c/${CLUSTER}/nodes?limit=1`);
  const row = ((await first.json()) as { rows: Array<Record<string, number>> }).rows[0]!;
  expect(row['heap_max_bytes']).toBeGreaterThan(0);
  expect(row['cpu_count']).toBeGreaterThan(0);
  const heap = (await cellTexts(page, HEAP))[0]!;
  const maxGb = row['heap_max_bytes']! / 1024 ** 3;
  expect(heap).toContain(' / ');
  expect(Number(heap.split(' / ')[1]!.split(' ')[0])).toBeCloseTo(maxGb, 0);
  const cpu = (await cellTexts(page, CPU))[0]!;
  expect(cpu).toContain(` of ${row['cpu_count']} core`);

  // Sorting still works and uses the percentages: descending heap puts the fullest node first.
  const byHeap = async () => (await page.request.get(`./api/c/${CLUSTER}/nodes?sort=heap&dir=desc&limit=1`)).json();
  const top = ((await byHeap()) as { rows: Array<{ name: string }> }).rows[0]!.name;
  await page.getByRole('columnheader', { name: /Heap/ }).getByRole('button').click();
  await expect(page.getByRole('columnheader', { name: /Heap/ })).toHaveAttribute('aria-sort', 'descending');
  await expect(page.locator('.body [role="row"] .namelink').first()).toHaveText(top);

  // Remembered in localStorage: a reload keeps Absolute.
  await page.reload();
  await waitForRows(page);
  await expect(units(page, 'absolute')).toBeChecked();
  expect(await page.evaluate(() => localStorage.getItem('ap.nodeUnits'))).toBe('"absolute"');
  await units(page, 'percent').check();
  await page.reload();
  await waitForRows(page);
  await expect(units(page, 'percent')).toBeChecked();
});

test('a figure ES did not report is an em dash in both modes, and the hint explains the switch', async ({ page }) => {
  // Rewrite the first node so it has no memory figures, no processor count and no disk size.
  await page.route('**/api/c/*/nodes?*', async (route) => {
    // identity: Firefox asks for zstd, which Playwright cannot decode when it rewrites the body
    const response = await route.fetch({ headers: { ...route.request().headers(), 'accept-encoding': 'identity' } });
    const body = (await response.json()) as { rows: Array<Record<string, unknown>> };
    const r = body.rows[0]!;
    Object.assign(r, { ram_max_bytes: null, ram_used_bytes: null, cpu_count: null, disk_total_bytes: null, heap_used_bytes: null });
    await route.fulfill({ response, json: body });
  });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes?x=1`.replace('?x=1', ''));
  await waitForRows(page);
  await units(page, 'absolute').check();
  const row = page.locator('.body [role="row"]').first();
  await expect(row.locator('.cell').nth(await colIndex(page, RAM))).toHaveText('—');
  await expect(row.locator('.cell').nth(await colIndex(page, CPU))).toHaveText('—');
  await expect(row.locator('.cell').nth(await colIndex(page, DISK))).toHaveText('—');
  await expect(row.locator('.cell').nth(await colIndex(page, HEAP))).toHaveText('—');
  // the second node is complete
  await expect(page.locator('.body [role="row"]').nth(1).locator('.cell').nth(await colIndex(page, RAM))).toContainText(' / ');
  await units(page, 'percent').check();
  await expect(row.locator('.cell').nth(await colIndex(page, CPU))).toContainText('%');

  // The hint: keyboard focus shows it, Escape closes it.
  const hint = page.locator('[data-testid="nodes-units-group"] [data-testid="hint"]');
  await hint.focus();
  await expect(page.locator('[data-testid="nodes-units-group"] [data-testid="hint-text"]')).toContainText('JVM heap');
  await expect(page.locator('[data-testid="nodes-units-group"] [data-testid="hint-text"]')).toContainText('cores');
  await shot(page, 'nodes-units-hint');
  await page.keyboard.press('Escape');
  await expect(page.locator('[data-testid="nodes-units-group"] [data-testid="hint-text"]')).toHaveCount(0);
});
