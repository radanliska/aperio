import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Every table is sortable by each of its columns (CONTRIBUTING.md, "Tables"). This tour opens every
 * screen of the menu and every section, tab, and detail view of it that shows a table, and fails for
 * a visible column header that is neither sortable (`aria-sort`) nor marked as deliberately not
 * sortable with a reason (`data-sort-exempt`). A header may carry the marker only for an action or
 * selection column; the check also prints the exemptions so a review sees them. The unit test
 * `sortableHeaders.test.ts` keeps raw `<th>` out of the sources; this one checks what is rendered.
 * Read only; the mock has ILM-managed indices, moving shards, and the usual repositories.
 */
const base = `./#/c/${CLUSTER}`;

interface Found {
  table: string;
  missing: string[];
  exempt: Array<{ header: string; reason: string }>;
  sortable: number;
}

async function audit(page: Page): Promise<Found[]> {
  return page.evaluate(() => {
    const out: Found[] = [];
    const visible = (el: Element) => el.getClientRects().length > 0;
    // A table is a <table> or the virtual table (role="table").
    for (const table of Array.from(document.querySelectorAll('table, [role="table"]')).filter(visible)) {
      const heads = Array.from(table.querySelectorAll('th[scope="col"], th:not([scope]), [role="columnheader"]')).filter(visible);
      if (heads.length === 0) continue;
      const found: Found = { table: table.getAttribute('aria-label') ?? table.getAttribute('data-testid') ?? 'table', missing: [], exempt: [], sortable: 0 };
      for (const h of heads) {
        const text = (h.textContent ?? '').trim().replace(/\s+/g, ' ').slice(0, 40);
        const reason = h.getAttribute('data-sort-exempt');
        if (h.hasAttribute('aria-sort')) found.sortable += 1;
        else if (reason !== null && reason.trim() !== '') found.exempt.push({ header: text, reason });
        else found.missing.push(text || '(empty header)');
      }
      out.push(found);
    }
    return out;
  }) as Promise<Found[]>;
}

/**
 * A header keeps its words whole (no ellipsis, no clipped help icon or sort arrow), and a cell of buttons is not cut
 * (the Actions column). Looks at every visible virtual-table header and at the first row of buttons of each table.
 */
async function clipped(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    const visible = (el: Element) => el.getClientRects().length > 0;
    for (const h of Array.from(document.querySelectorAll('[role="columnheader"]')).filter(visible)) {
      const el = h as HTMLElement;
      if (el.scrollWidth > el.clientWidth) out.push(`header "${(el.textContent ?? '').trim().replace(/\s+/g, ' ')}" ${el.scrollWidth} > ${el.clientWidth}`);
    }
    for (const n of Array.from(document.querySelectorAll('[data-testid="reloc-node-net"]')).filter(visible)) {
      const el = n as HTMLElement;
      const card = el.closest('.card') as HTMLElement;
      if (el.scrollWidth > el.clientWidth || el.getBoundingClientRect().right > card.getBoundingClientRect().right) out.push(`node card traffic "${(el.textContent ?? '').trim()}"`);
      const right = card.getBoundingClientRect().right;
      if (right > document.documentElement.clientWidth) out.push(`node card "${card.querySelector('.nm')?.textContent}" ends at ${Math.round(right)} px, past the viewport`);
    }
    for (const c of Array.from(document.querySelectorAll('[role="table"] [role="row"]:not(.header) [role="cell"]')).filter(visible).slice(0, 400)) {
      const el = c as HTMLElement;
      if (el.querySelectorAll('button').length > 1 && el.scrollWidth > el.clientWidth) out.push(`cell of buttons "${(el.textContent ?? '').trim().replace(/\s+/g, ' ').slice(0, 30)}" ${el.scrollWidth} > ${el.clientWidth}`);
    }
    return Array.from(new Set(out));
  });
}

const audited: string[] = [];
const clippedAll: string[] = [];
const exemptions: string[] = [];

async function check(page: Page, where: string): Promise<void> {
  // Give the screen a moment to fetch and draw (every screen of this tour is read only and fast on the mock).
  await page.waitForLoadState('networkidle').catch(() => undefined);
  await page.waitForTimeout(500);
  const tables = await audit(page);
  for (const c of await clipped(page)) clippedAll.push(`${where}: ${c}`);
  for (const t of tables) {
    expect(t.missing, `${where}: "${t.table}" has column headers that are neither sortable nor marked exempt`).toEqual([]);
    audited.push(`${where} / ${t.table}: ${t.sortable} sortable`);
    for (const e of t.exempt) exemptions.push(`${where} / ${t.table} / ${e.header}: ${e.reason}`);
  }
}

async function open(page: Page, route: string, where: string, ready?: string): Promise<void> {
  await page.goto(`${base}/${route}`);
  if (ready) await expect(page.getByTestId(ready).first()).toBeVisible();
  await check(page, where);
}

test('every table of every screen has sortable headers or an explicit exemption', async ({ page }) => {
  test.setTimeout(300_000);
  await login(page);
  await page.goto(`${base}/grid`);
  const indices = await (await page.request.get(`api/c/${CLUSTER}/indices?limit=5`)).json();
  const index: string = indices.rows[0].name;
  const nodes = await (await page.request.get(`api/c/${CLUSTER}/nodes?limit=3`)).json();
  const node: string = nodes.rows[0].name;
  const streams = await (await page.request.get(`api/c/${CLUSTER}/data-streams?limit=3`)).json();
  const stream: string = streams.rows[0].name;

  await open(page, 'indices', 'Indices');
  await open(page, 'nodes', 'Nodes');
  await page.getByTestId('nodes-net').getByText('Node-to-node', { exact: true }).click();
  await expect(page.getByTestId('nodes-net-note')).toBeVisible();
  await check(page, 'Nodes (network columns)');
  await open(page, `node/${encodeURIComponent(node)}`, 'Node detail');
  await open(page, `node/${encodeURIComponent(node)}/shards`, 'Node shards');
  for (const section of ['settings', 'mappings', 'stats', 'shards', 'aliases', 'ilm']) {
    await open(page, `index/${encodeURIComponent(index)}/${section}`, `Index ${section}`);
  }
  await open(page, 'aliases', 'Aliases');
  await open(page, 'datastreams', 'Data streams');
  await open(page, `datastreams/${encodeURIComponent(stream)}`, 'Data stream detail');
  await open(page, 'ilm', 'ILM policies');
  await page.getByTestId('ilm-retention-view').locator('input[data-view="tiers"]').check();
  await check(page, 'ILM policies (tiers)');
  await page.getByTestId('ilm-policy-view-switch').locator('input[data-view="usage"]').check();
  await check(page, 'ILM policies (usage)');
  await open(page, 'ilm/indices', 'ILM indices');
  for (const tab of ['', 'list', 'running']) await open(page, `snapshots${tab ? `/${tab}` : ''}`, `Snapshots ${tab || 'repositories'}`);
  await open(page, 'templates', 'Templates');
  for (const kind of ['legacy', 'component']) {
    await page.getByTestId(`tpl-tab-${kind}`).click();
    await check(page, `Templates ${kind}`);
  }
  await open(page, 'health', 'Health check');
  // Open every check that has a table of offenders.
  const toggles = page.locator('button[aria-controls^="hc-"][aria-expanded="false"]');
  while ((await toggles.count()) > 0) await toggles.first().click({ timeout: 2000 });
  await check(page, 'Health check (details)');
  for (const sub of ['pools/pools', 'pools/nodes', 'tasks', 'queue', 'pressure', 'rates/nodes', 'rates/indices', 'hotspots/nodes', 'hotspots/shards', 'hotspots/skew', 'hotspots/placement']) {
    await open(page, `ops${sub ? `/${sub}` : ''}`, `Performance ${sub}`);
  }
  await open(page, 'relocating', 'Relocating');
  await page.getByTestId('reloc-net').selectOption({ index: 1 });
  await expect(page.getByTestId('reloc-node-net').first()).toBeVisible();
  await check(page, 'Relocating (traffic on the cards)');
  await open(page, 'relocating/planned', 'Relocating planned');
  for (const sub of ['', 'indices', 'inspector']) await open(page, `searchanalysis${sub ? `/${sub}` : ''}`, `Search analysis ${sub || 'shapes'}`);
  await open(page, 'capacity', 'Capacity planner');
  await open(page, 'cat', 'Cat');
  await open(page, 'forcemerge', 'Force merge advisor');
  await open(page, 'forcemerge/ilm', 'Force merge ILM');
  await open(page, 'analysis', 'Analysis');
  await open(page, 'console', 'REST console');
  await open(page, 'events', 'Events');

  expect(clippedAll, 'headers and button cells are whole at the viewport width').toEqual([]);
  // The tour must have seen the tables it is meant to guard.
  expect(audited.length, audited.join('\n')).toBeGreaterThan(20);
  console.log(`audited ${audited.length} tables; ${exemptions.length} exempt columns:\n${exemptions.join('\n')}`);
  // Exemptions are only for action and selection columns.
  for (const e of exemptions) expect(e, 'an exemption must name a reason').toMatch(/: .{8,}/);
});

test('headers stay whole at a narrow window too (the table scrolls sideways instead)', async ({ page }) => {
  test.setTimeout(120_000);
  await page.setViewportSize({ width: 1000, height: 800 });
  await login(page);
  for (const [route, where] of [
    ['templates', 'Templates'],
    ['nodes', 'Nodes'],
    ['ilm', 'ILM policies'],
    ['aliases', 'Aliases'],
    ['datastreams', 'Data streams'],
    ['snapshots/list', 'Snapshots list'],
  ]) {
    await page.goto(`${base}/${route}`);
    await page.waitForLoadState('networkidle').catch(() => undefined);
    await page.waitForTimeout(500);
    expect(await clipped(page), `${where} at 1000 px`).toEqual([]);
  }
});

test('column widths stay put while a long table is scrolled up and down', async ({ page }) => {
  test.setTimeout(120_000);
  await login(page);
  await open(page, 'ilm/indices', 'ILM indices');
  await page.waitForTimeout(800);
  const widths = () =>
    page.evaluate(() => Array.from(document.querySelectorAll('[role="table"] [role="columnheader"]')).map((h) => Math.round((h as HTMLElement).getBoundingClientRect().width)));
  const scroller = page.locator('.scroller').first();
  const first = await widths();
  for (let pass = 0; pass < 12; pass += 1) {
    await scroller.evaluate((el) => el.scrollTo({ top: el.scrollHeight }));
    await page.waitForTimeout(150);
    await scroller.evaluate((el) => el.scrollTo({ top: 0 }));
    await page.waitForTimeout(150);
  }
  const last = await widths();
  last.forEach((w, i) => expect(Math.abs(w - first[i]), `column ${i} went from ${first[i]} to ${w} px`).toBeLessThanOrEqual(24));
});
