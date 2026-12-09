import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Data cells are shown whole. A cell of a table (the virtual table or a plain one) whose content is wider than the
 * cell would show an ellipsis or cut text; that is a defect for numbers, sizes, counts, and chips. A name or another
 * identifier may keep its ellipsis only when the full value is available on hover (a `title` on the cell or on an
 * element inside it, the convention of the Name columns). The tour covers the windowed tables at 1440 px and 1000 px
 * in the light and the dark theme; the Nodes table is also checked with the widest role set that exists (every role
 * letter on one node) and with the network columns, up to 1920 px. Read only.
 *
 * APERIO_E2E_SHOTS=<dir> also saves a screenshot of every screen (used to look at the dark theme by eye).
 */
const base = `./#/c/${CLUSTER}`;
const shots = process.env['APERIO_E2E_SHOTS'];

async function cut(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    const visible = (el: Element) => el.getClientRects().length > 0;
    const headers = (el: Element): string => {
      const table = el.closest('[role="table"], table');
      const row = el.closest('[role="row"], tr');
      if (!table || !row) return '';
      const idx = Array.from(row.children).indexOf(el);
      const head = table.querySelectorAll('[role="columnheader"], th')[idx];
      return (head?.textContent ?? '').trim().replace(/\s+/g, ' ').slice(0, 30);
    };
    const cells = Array.from(document.querySelectorAll('[role="table"] [role="row"]:not(.header) > [role="cell"], table td')).filter(visible);
    for (const c of cells.slice(0, 600)) {
      const el = c as HTMLElement;
      const text = (el.textContent ?? '').trim().replace(/\s+/g, ' ');
      if (text === '') continue;
      // Anything inside the cell that is wider than the cell (a chip or text that overflows, or the cell itself clipped).
      let wide = el.scrollWidth > el.clientWidth + 1;
      let titled = el.hasAttribute('title') || el.querySelector('[title]') !== null;
      for (const d of Array.from(el.querySelectorAll('*')) as HTMLElement[]) {
        if (d.scrollWidth > d.clientWidth + 1 && getComputedStyle(d).overflow !== 'visible') {
          wide = true;
          titled = titled || d.hasAttribute('title') || d.closest('[title]') !== null;
        }
      }
      if (!wide) continue;
      out.push(`${titled ? 'TITLED ' : ''}column "${headers(el)}": "${text.slice(0, 40)}" (${el.scrollWidth} > ${el.clientWidth})`);
    }
    return Array.from(new Set(out));
  });
}

async function settle(page: Page): Promise<void> {
  await page.waitForLoadState('networkidle').catch(() => undefined);
  await page.waitForTimeout(700);
}

/** Columns of names and free text: the Name convention (ellipsis, full value in a `title`). */
const IDENTIFIERS = /^(Name|Alias|Index|Policy|Template|Step|Reason|Composed of|Node|index|Index ▲)[^"]*"/;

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

for (const theme of ['light', 'dark'] as const) {
  for (const width of [1440, 1000]) {
    test(`no data cell is cut, ${theme} theme at ${width} px`, async ({ page }) => {
      test.setTimeout(240_000);
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme: theme });
      await login(page);
      const findings: string[] = [];
      for (const [route, where] of SCREENS) {
        await page.goto(`${base}/${route}`);
        await settle(page);
        if (shots) await page.screenshot({ path: `${shots}/${theme}-${width}-${route.replace(/\//g, '_')}.png` });
        for (const f of await cut(page)) findings.push(`${where}: ${f}`);
        if (route === 'nodes') {
          await page.getByTestId('nodes-net').getByText('Node-to-node', { exact: true }).click();
          await expect(page.getByTestId('nodes-net-note')).toBeVisible();
          await settle(page);
          if (shots) await page.screenshot({ path: `${shots}/${theme}-${width}-nodes_net.png` });
          for (const f of await cut(page)) findings.push(`Nodes (network columns): ${f}`);
        }
      }
      console.log(`${theme} ${width}:\n${findings.join('\n')}`);
      // A name or another identifier may keep its ellipsis when its full value is on hover; everything else is whole.
      expect(findings.filter((f) => !(f.includes('TITLED ') && IDENTIFIERS.test(f.replace(/^.*?column "/, '')))), 'cut data cells').toEqual([]);
    });
  }
}

test('the Roles column stays narrow for the usual role sets', async ({ page }) => {
  await login(page);
  await page.goto(`${base}/nodes`);
  await settle(page);
  const w = await page.locator('[role="columnheader"]').filter({ hasText: 'Roles' }).evaluate((el) => el.getBoundingClientRect().width);
  expect(w, 'the mock has at most four roles on a node: the column keeps its base width').toBeLessThanOrEqual(112);
});

test('the Roles column shows every role letter of the widest role set, with and without the network columns', async ({ page }) => {
  test.setTimeout(180_000);
  await login(page);
  // The mock has at most four roles on a node; the widest real set is every letter ES prints.
  const all = 'cdfhilmrstvw';
  await page.route(/\/api\/c\/[^/]+\/nodes\?/, async (route) => {
    const res = await route.fetch();
    const body = await res.json();
    for (const r of body.rows ?? []) r.roles = all;
    await route.fulfill({ response: res, json: body });
  });
  for (const width of [1440, 1920]) {
    await page.setViewportSize({ width, height: 900 });
    for (const net of [false, true]) {
      await page.goto(`${base}/nodes`);
      await settle(page);
      await page.getByTestId('nodes-net').getByText(net ? 'Node-to-node' : 'Off', { exact: true }).click();
      if (net) await expect(page.getByTestId('nodes-net-note')).toBeVisible();
      await settle(page);
      const roles = page.locator('.body [role="row"] .roles').first();
      await expect(roles).toBeVisible();
      const m = await roles.evaluate((el) => {
        const cell = el.closest('[role="cell"]') as HTMLElement;
        const last = el.lastElementChild as HTMLElement;
        return {
          letters: el.querySelectorAll('.role').length,
          cellRight: cell.getBoundingClientRect().right - 10,
          lastRight: last.getBoundingClientRect().right,
          clipped: cell.scrollWidth > cell.clientWidth + 1,
          pageScrolls: document.documentElement.scrollWidth > document.documentElement.clientWidth,
        };
      });
      const where = `${width} px${net ? ' with network columns' : ''}`;
      expect(m.letters, where).toBe(all.length);
      expect(m.clipped, `${where}: roles cell is cut`).toBe(false);
      expect(m.lastRight, `${where}: last role letter is past the cell`).toBeLessThanOrEqual(m.cellRight + 1);
      if (shots) await page.screenshot({ path: `${shots}/roles-${width}${net ? '-net' : ''}.png` });
    }
  }
});
