import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Locator, type Page } from '@playwright/test';
import { CLUSTER, loadedRows, login } from './helpers';

/**
 * Resizable table columns: a drag on the right edge of a column header, the keyboard on the same handle, persistence in
 * localStorage (`ap.colw`), and the storage failure modes. Read only.
 */
const nodes = `./#/c/${CLUSTER}/nodes`;
const SCREENS: Array<[string, string]> = [
  ['indices', 'Indices'],
  ['nodes', 'Nodes'],
  ['aliases', 'Aliases'],
  ['templates', 'Templates'],
  ['snapshots/list', 'Snapshots list'],
  ['ilm', 'ILM policies'],
  ['ilm/indices', 'ILM indices'],
  ['datastreams', 'Data streams'],
  ['relocating', 'Relocating'],
  ['cat', 'Cat'],
];

const handle = (page: Page, key: string): Locator => page.getByTestId(`col-resize-${key}`);
const header = (page: Page, key: string): Locator => handle(page, key).locator('xpath=..');
const width = (loc: Locator): Promise<number> => loc.evaluate((el) => el.getBoundingClientRect().width);

async function open(page: Page): Promise<void> {
  await login(page);
  await page.goto(nodes);
  await expect(loadedRows(page).first()).toBeVisible({ timeout: 20_000 });
  await expect(handle(page, 'name')).toBeVisible({ timeout: 20_000 });
}

async function drag(page: Page, key: string, dx: number): Promise<void> {
  const box = await handle(page, key).boundingBox();
  if (!box) throw new Error('no handle');
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 1; i <= 5; i++) await page.mouse.move(x + (dx * i) / 5, y);
  await page.mouse.up();
}

const stored = (page: Page) => page.evaluate(() => localStorage.getItem('ap.colw'));

test('a drag resizes the column, the first cell follows, and nothing sorts', async ({ page }) => {
  await open(page);
  const requests: string[] = [];
  page.on('request', (r) => {
    if (/nodes\?/.test(r.url())) requests.push(r.url());
  });
  const sortsBefore = await page.locator('[role="columnheader"]').evaluateAll((els) => els.map((e) => e.getAttribute('aria-sort')));
  const w0 = await width(header(page, 'name'));
  await drag(page, 'name', 80);
  await expect.poll(() => width(header(page, 'name'))).toBeGreaterThan(w0 + 78);
  expect(Math.abs((await width(header(page, 'name'))) - (w0 + 80))).toBeLessThanOrEqual(2);
  const cell = page.locator('.body [role="row"] [role="cell"]').first();
  expect(Math.abs((await width(cell)) - (await width(header(page, 'name'))))).toBeLessThanOrEqual(1);
  expect(await page.locator('[role="columnheader"]').evaluateAll((els) => els.map((e) => e.getAttribute('aria-sort')))).toEqual(sortsBefore);
  expect(requests.filter((u) => /[?&]sort=/.test(u) && !/[?&]sort=name\b/.test(u))).toEqual([]);
  expect(await handle(page, 'name').evaluate((el) => getComputedStyle(el).touchAction)).toBe('none');
});

test('the width persists across a reload and stays exactly the stored width', async ({ page }) => {
  await open(page);
  const w0 = await width(header(page, 'name'));
  await drag(page, 'name', 80);
  await expect(page.getByTestId('col-reset-all')).toBeVisible();
  const raw = await stored(page);
  expect(JSON.parse(raw ?? '{}')['nodes']['name']).toBeGreaterThan(w0 + 70);
  const px = JSON.parse(raw ?? '{}')['nodes']['name'] as number;
  await page.reload();
  await expect(handle(page, 'name')).toBeVisible();
  await expect(loadedRows(page).first()).toBeVisible();
  expect(Math.abs((await width(header(page, 'name'))) - px)).toBeLessThanOrEqual(1);
  await page.waitForTimeout(2000);
  expect(Math.abs((await width(header(page, 'name'))) - px)).toBeLessThanOrEqual(1);
});

test('the width is limited to 48 and 1000 px', async ({ page }) => {
  await open(page);
  await drag(page, 'name', -2000);
  await expect.poll(() => width(header(page, 'name'))).toBe(48);
  await drag(page, 'name', 5000);
  await expect.poll(() => width(header(page, 'name'))).toBe(1000);
});

test('the keyboard resizes: arrows, Shift, Home; Tab keeps moving', async ({ page }) => {
  await open(page);
  const h = handle(page, 'name');
  await page.getByRole('button', { name: /^Name/ }).first().focus();
  await page.keyboard.press('Tab');
  await expect(h).toBeFocused();
  const w0 = await width(header(page, 'name'));
  for (let i = 0; i < 3; i++) await page.keyboard.press('ArrowRight');
  await expect.poll(() => width(header(page, 'name'))).toBeGreaterThanOrEqual(w0 + 29);
  expect(Math.abs((await width(header(page, 'name'))) - (w0 + 30))).toBeLessThanOrEqual(1);
  await page.keyboard.press('Shift+ArrowRight');
  await expect.poll(async () => Math.round((await width(header(page, 'name'))) - w0)).toBe(80);
  await page.keyboard.press('ArrowLeft');
  await expect.poll(async () => Math.round((await width(header(page, 'name'))) - w0)).toBe(70);
  await expect(h).toHaveAttribute('aria-valuenow', String(Math.round(w0 + 70)));
  await page.keyboard.press('Home');
  await expect.poll(async () => Math.abs((await width(header(page, 'name'))) - w0)).toBeLessThanOrEqual(1);
  await page.keyboard.press('Tab');
  await expect(h).not.toBeFocused();
});

test('a double click resets one column, the bar resets all, and the stored entry goes away', async ({ page }) => {
  await open(page);
  const nameW = await width(header(page, 'name'));
  const keys = await page.locator('[data-testid^="col-resize-"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-testid')!.slice('col-resize-'.length)));
  const other = keys.find((k) => k !== 'name' && k !== 'roles')!;
  const otherW = await width(header(page, other));
  await drag(page, 'name', 60);
  await drag(page, other, 40);
  await expect(page.getByTestId('col-reset-all')).toBeVisible();
  const otherResized = await width(header(page, other));
  expect(otherResized).toBeGreaterThan(otherW + 35);
  await handle(page, 'name').dblclick();
  await expect.poll(async () => Math.abs((await width(header(page, 'name'))) - nameW)).toBeLessThanOrEqual(1);
  expect(Math.abs((await width(header(page, other))) - otherResized)).toBeLessThanOrEqual(1);
  await page.getByTestId('col-reset-all').click();
  await expect(page.getByTestId('col-reset-all')).toHaveCount(0);
  await expect.poll(async () => Math.abs((await width(header(page, other))) - otherW)).toBeLessThanOrEqual(1);
  expect(await stored(page)).toBeNull();
});

test('the sort button still sorts after a resize', async ({ page }) => {
  await open(page);
  await drag(page, 'name', 50);
  const sortBtn = header(page, 'name').locator('.sortbtn');
  await sortBtn.click();
  await expect(header(page, 'name')).toHaveAttribute('aria-sort', /ascending|descending/);
});

test('storage failures fall back to defaults', async ({ browser }) => {
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  await login(page);
  await page.goto(nodes);
  await expect(handle(page, 'name')).toBeVisible();
  const def = await width(header(page, 'name'));
  await ctx.close();

  // (a) corrupt JSON
  {
    const c = await browser.newContext();
    const p = await c.newPage();
    await p.addInitScript(() => localStorage.setItem('ap.colw', '{bad json'));
    await login(p);
    await p.goto(nodes);
    await expect(handle(p, 'name')).toBeVisible();
    expect(Math.abs((await width(header(p, 'name'))) - def)).toBeLessThanOrEqual(2);
    await c.close();
  }
  // (b) an unknown column and a known one
  {
    const c = await browser.newContext();
    const p = await c.newPage();
    await p.addInitScript(() => localStorage.setItem('ap.colw', '{"nodes":{"gone":300,"name":200}}'));
    await login(p);
    await p.goto(nodes);
    await expect(handle(p, 'name')).toBeVisible();
    expect(Math.abs((await width(header(p, 'name'))) - 200)).toBeLessThanOrEqual(1);
    await expect(p.getByTestId('col-resize-gone')).toHaveCount(0);
    await c.close();
  }
  // (c) blocked storage
  {
    const c = await browser.newContext();
    const p = await c.newPage();
    await p.addInitScript(() => {
      Object.defineProperty(window, 'localStorage', {
        get() {
          throw new Error('blocked');
        },
      });
    });
    await login(p);
    await p.goto(nodes);
    await expect(handle(p, 'name')).toBeVisible();
    const w0 = await width(header(p, 'name'));
    await drag(p, 'name', 70);
    await expect.poll(() => width(header(p, 'name'))).toBeGreaterThan(w0 + 65);
    await c.close();
  }
});

test('at 320 px the handle works and only the table scrolls sideways', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 1400 });
  await open(page);
  const w0 = await width(header(page, 'name'));
  await handle(page, 'name').focus();
  await page.keyboard.press('ArrowRight');
  await expect.poll(() => width(header(page, 'name'))).toBeGreaterThan(w0 + 8);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
});

test('every windowed table has a handle on each data column', async ({ page }) => {
  test.setTimeout(180_000);
  await login(page);
  const findings: string[] = [];
  for (const [route, where] of SCREENS) {
    await page.goto(`./#/c/${CLUSTER}/${route}`);
    await page.waitForLoadState('networkidle').catch(() => undefined);
    await page.waitForTimeout(700);
    const r = await page.evaluate(() => {
      const visible = (el: Element) => el.getClientRects().length > 0;
      const heads = Array.from(document.querySelectorAll('[role="table"] [role="columnheader"]')).filter(visible);
      const data = heads.filter((h) => !h.classList.contains('check'));
      const handles = Array.from(document.querySelectorAll('[role="table"] [role="separator"]')).filter(visible);
      return { data: data.length, handles: handles.length };
    });
    if (r.data === 0 || r.data !== r.handles) findings.push(`${where}: ${r.data} columns, ${r.handles} handles`);
  }
  expect(findings).toEqual([]);
});

for (const scheme of ['light', 'dark'] as const) {
  test(`${scheme} theme: the Nodes table with a resized column and a focused handle has no axe violations`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await open(page);
    await drag(page, 'name', 40);
    await handle(page, 'name').focus();
    const result = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).include('main').analyze();
    expect(result.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join('; ')}`)).toEqual([]);
  });
}

test.describe('a plain table (thread pools by node)', () => {
  const url = `./#/c/${CLUSTER}/ops/pools/nodes`;
  async function openPools(page: Page) {
    await login(page);
    await page.goto(url);
    const table = page.getByTestId('pools-table');
    await expect(table).toBeVisible();
    await expect(page.getByTestId('pools-row').first()).toBeVisible();
    return table;
  }
  const firstHandle = (table: Locator) => table.locator('.rt-handle').first();
  const th = (table: Locator) => table.locator('thead th').first();
  async function dragHandle(page: Page, h: Locator, dx: number) {
    const box = await h.boundingBox();
    if (!box) throw new Error('no handle');
    const x = box.x + box.width / 2;
    const y = box.y + box.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    for (let i = 1; i <= 5; i++) await page.mouse.move(x + (dx * i) / 5, y);
    await page.mouse.up();
  }

  test('drag, persist, keyboard, reset, sorting', async ({ page }) => {
    const table = await openPools(page);
    const w0 = await width(th(table));
    await dragHandle(page, firstHandle(table), 70);
    await expect.poll(() => width(th(table))).toBeGreaterThan(w0 + 66);
    expect(Math.abs((await width(th(table))) - (w0 + 70))).toBeLessThanOrEqual(2);
    const cell = table.locator('tbody tr').first().locator('td').first();
    expect(Math.abs((await width(cell)) - (await width(th(table))))).toBeLessThanOrEqual(1);
    await expect(page.getByTestId('col-reset-all')).toBeVisible();
    const px = Math.round(await width(th(table)));
    // persists across a reload and stays put
    await page.reload();
    await expect(page.getByTestId('pools-row').first()).toBeVisible();
    await page.waitForTimeout(1500);
    expect(Math.abs((await width(th(page.getByTestId('pools-table')))) - px)).toBeLessThanOrEqual(1);
    // keyboard
    const t2 = page.getByTestId('pools-table');
    await firstHandle(t2).focus();
    await page.keyboard.press('ArrowRight');
    await expect.poll(async () => Math.round(await width(th(t2)))).toBe(px + 10);
    await page.keyboard.press('Shift+ArrowLeft');
    await expect.poll(async () => Math.round(await width(th(t2)))).toBe(px - 40);
    await page.keyboard.press('Home');
    await expect.poll(async () => Math.abs((await width(th(t2))) - w0)).toBeLessThanOrEqual(2);
    // sorting still works after a resize
    await dragHandle(page, firstHandle(t2), 30);
    await t2.locator('thead th').first().locator('button.sortbtn').click();
    await expect(t2.locator('thead th').first()).toHaveAttribute('aria-sort', /ascending|descending/);
    // reset all
    await page.getByTestId('col-reset-all').click();
    await expect(page.getByTestId('col-reset-all')).toHaveCount(0);
    await expect.poll(async () => Math.abs((await width(th(t2))) - w0)).toBeLessThanOrEqual(2);
    expect(await stored(page)).toBeNull();
  });

  for (const scheme of ['light', 'dark'] as const) {
    test(`${scheme} theme: no axe violations with a resized column`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: scheme });
      const table = await openPools(page);
      await dragHandle(page, firstHandle(table), 30);
      await firstHandle(table).focus();
      const result = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).include('main').analyze();
      expect(result.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join('; ')}`)).toEqual([]);
    });
  }
});
