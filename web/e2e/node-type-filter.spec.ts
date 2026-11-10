import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';
import { gridState, openGrid, waitGridComplete } from './gridhelpers';
import { cardNames, matrixState, openMatrix, waitMatrix } from './overviewhelpers';

/**
 * Node-type (role) filter on the density map and the shard matrix (backlog item 16) against the
 * 50k index / 200 node mock. Read only. Every view has its own selection that starts empty when
 * the view is entered; the other filters are not reset.
 */
const roleBtn = (page: Page, scope: string, name: string) => page.locator(`${scope} [data-testid="role-filter"] [data-role="${name}"]`);
const modeBtn = (page: Page, scope: string, name: 'or' | 'and') => page.locator(`${scope} [data-testid="role-filter"] [data-mode="${name}"]`);
const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });
const GRID = '[data-testid="grid-view"]';
const MATRIX = '[data-testid="shard-matrix"]';
const tab = (page: Page, name: string) => page.getByRole('link', { name, exact: true });
/** The Nodes tab, once its content (not the view that is being left) is on screen. */
async function openNodes(page: Page): Promise<void> {
  await tab(page, 'Nodes').click();
  await expect(page.getByTestId('nodes-units')).toBeVisible();
}

interface GridAnswer {
  matched: number;
  total: number;
  cols: { total: number; names: Array<string | null> };
}
async function api(page: Page, params: string): Promise<GridAnswer> {
  const r = await page.request.get(`./api/c/${CLUSTER}/grid?limit=1&${params}`);
  expect(r.ok()).toBe(true);
  return (await r.json()) as GridAnswer;
}
const summary = (page: Page) => page.getByTestId('grid-summary');
const num = (s: string) => Number(s.replace(/,/g, ''));

test('density map: role buttons narrow the node columns, hide empty rows, and "Show empty rows" brings them back', async ({ page }) => {
  await login(page);
  await openGrid(page);
  const all = await gridState(page);
  expect(all.matched).toBeGreaterThan(40_000);
  const total = all.matched!;
  await expect(summary(page)).not.toContainText('selected nodes');
  // No selection: OR is the default mode, the switch is disabled.
  await expect(modeBtn(page, GRID, 'or')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('show-empty-rows')).toBeDisabled();

  const warm = await api(page, 'role=warm');
  const warmNodes = warm.cols.total - 1;
  expect(warmNodes).toBeGreaterThan(2);
  expect(warm.matched).toBeLessThan(total);
  expect(warm.matched).toBeGreaterThan(0);

  await roleBtn(page, GRID, 'warm').click();
  await expect(roleBtn(page, GRID, 'warm')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(async () => (await gridState(page)).matched).toBe(warm.matched);
  await waitGridComplete(page);
  await expect(summary(page)).toContainText(`${warm.matched.toLocaleString('en-US')} indices with shards on the selected nodes`);
  await expect(summary(page)).toContainText(`by ${warmNodes} nodes plus a column for unassigned shards`);
  expect((await gridState(page)).cols).toBe(warmNodes + 1);
  await shot(page, 'node-type-grid-warm-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'node-type-grid-warm-dark');
  await page.emulateMedia({ colorScheme: 'light' });

  // The grid and the API agree for AND and OR, and the node bucket applies to the narrowed list.
  await roleBtn(page, GRID, 'cold').click();
  const either = await api(page, 'role=warm,cold');
  await expect.poll(async () => (await gridState(page)).matched).toBe(either.matched);
  expect(either.cols.total).toBeGreaterThan(warm.cols.total);
  await modeBtn(page, GRID, 'and').click();
  const both = await api(page, 'role=warm,cold&role_mode=and');
  expect(both.cols.total - 1).toBeGreaterThan(0); // the mock has nodes that are both warm and cold ("cw")
  expect(both.cols.total).toBeLessThan(warm.cols.total);
  await expect.poll(async () => (await gridState(page)).matched).toBe(both.matched);
  await waitGridComplete(page);
  expect((await gridState(page)).cols).toBe(both.cols.total);
  // cold AND hot: no node has both, so only the unassigned column is left.
  await roleBtn(page, GRID, 'warm').click();
  await roleBtn(page, GRID, 'hot').click();
  const none = await api(page, 'role=cold,hot&role_mode=and');
  expect(none.cols.total).toBe(1);
  await expect.poll(async () => (await gridState(page)).matched).toBe(none.matched);
  await waitGridComplete(page);
  expect((await gridState(page)).cols).toBe(1);
  await expect(summary(page)).toContainText('by 0 nodes plus a column for unassigned shards');
  await shot(page, 'node-type-grid-none-light');
  await modeBtn(page, GRID, 'or').click();
  await roleBtn(page, GRID, 'hot').click();
  await roleBtn(page, GRID, 'cold').click();
  await roleBtn(page, GRID, 'warm').click();
  await expect.poll(async () => (await gridState(page)).matched).toBe(warm.matched);
  await waitGridComplete(page);

  // Show empty rows: every index is a row again, the columns stay narrowed.
  const sw = page.getByTestId('show-empty-rows');
  await expect(sw).toBeEnabled();
  await sw.check();
  await expect.poll(async () => (await gridState(page)).matched).toBe(total);
  await waitGridComplete(page);
  expect((await gridState(page)).cols).toBe(warmNodes + 1);
  await expect(summary(page)).not.toContainText('with shards on the selected nodes');
  await expect(summary(page)).toContainText(`${warmNodes} selected nodes`);
  await sw.uncheck();
  await expect.poll(async () => (await gridState(page)).matched).toBe(warm.matched);

  // Hints: the "?" next to the buttons and next to the switch.
  // The zone buttons of the same bar have a hint of their own (the middle one); this test is about the other two.
  const hints = page.locator(`${GRID} .rolebar [data-testid="hint"]`);
  await expect(hints).toHaveCount(3);
  await hints.first().focus();
  await expect(page.locator(`${GRID} .rolebar [data-testid="hint-text"]`)).toContainText('column for unassigned shards always stays');
  await hints.last().focus();
  await expect(page.locator(`${GRID} .rolebar [data-testid="hint-text"]`)).toContainText('no shard on the shown nodes');
  await shot(page, 'node-type-grid-hint');

  // Deselecting the last role brings the full grid back and disables the switch again.
  await page.locator(GRID).click({ position: { x: 5, y: 5 } });
  await roleBtn(page, GRID, 'warm').click();
  await expect.poll(async () => (await gridState(page)).matched).toBe(total);
  await expect(sw).toBeDisabled();
});

test('the selection starts fresh on every tab change; the other filters and the summary-strip links keep working', async ({ page }) => {
  await login(page);
  await openGrid(page);
  // A role, plus the other filters that must survive: a shard-state chip and the density view.
  await roleBtn(page, GRID, 'hot').click();
  await modeBtn(page, GRID, 'and').click();
  await roleBtn(page, GRID, 'master').click();
  await page.getByTestId('shard-chip-unassigned').click();
  await expect(page.getByTestId('shard-chip-unassigned')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(async () => (await gridState(page)).matched).toBeGreaterThanOrEqual(0);

  // Leave and come back: no roles, AND is OR again, the chip is still on, the density map is shown.
  await openNodes(page);
  await expect(page.locator('[data-testid="role-filter"] [data-role="hot"]')).toHaveAttribute('aria-pressed', 'false');
  await tab(page, 'Overview').click();
  await expect(page.getByTestId('grid-view')).toBeVisible();
  await waitGridComplete(page);
  await expect(roleBtn(page, GRID, 'hot')).toHaveAttribute('aria-pressed', 'false');
  await expect(roleBtn(page, GRID, 'master')).toHaveAttribute('aria-pressed', 'false');
  await expect(modeBtn(page, GRID, 'or')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('shard-chip-unassigned')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('show-empty-rows')).toBeDisabled();
  await expect(summary(page)).not.toContainText('selected nodes');

  // The Nodes tab: its roles are cleared on the way out as well, its name box is kept.
  await openNodes(page);
  await page.getByPlaceholder('Filter by name (substring or * glob)').fill('es-warm');
  await roleBtn(page, '.view', 'warm').click();
  await expect(roleBtn(page, '.view', 'warm')).toHaveAttribute('aria-pressed', 'true');
  await goToTab(page, 'Indices');
  await expect(page.getByTestId('nodes-units')).toHaveCount(0);
  await openNodes(page);
  await expect(roleBtn(page, '.view', 'warm')).toHaveAttribute('aria-pressed', 'false');
  await expect(page.getByPlaceholder('Filter by name (substring or * glob)')).toHaveValue('es-warm');

  // Own selection per view: a role chosen on the Nodes tab does not show up on the density map.
  await roleBtn(page, '.view', 'cold').click();
  await tab(page, 'Overview').click();
  await waitGridComplete(page);
  await expect(roleBtn(page, GRID, 'cold')).toHaveAttribute('aria-pressed', 'false');
  expect((await gridState(page)).cols).toBeGreaterThan(100);

  // Summary-strip link with a role selected on the Nodes tab: the preset arrives, the roles do not.
  await openNodes(page);
  await roleBtn(page, '.view', 'hot').click();
  await page.getByTestId('strip-unassigned').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/grid`));
  await expect(page.getByTestId('shard-chip-unassigned')).toHaveAttribute('aria-pressed', 'true');
  await waitGridComplete(page);
  await expect(roleBtn(page, GRID, 'hot')).toHaveAttribute('aria-pressed', 'false');
  const unassigned = await api(page, 'shard_state=unassigned');
  expect((await gridState(page)).matched).toBe(unassigned.matched);
  // ... and from the density map itself, with a role selected: the link applies the filter at once.
  await roleBtn(page, GRID, 'warm').click();
  await page.getByTestId('strip-initializing').click();
  await expect(page.getByTestId('shard-chip-initializing')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('shard-chip-unassigned')).toHaveAttribute('aria-pressed', 'false');
});

test('shard matrix: its own role buttons narrow the node rows, with the hidden-shards note, fresh on every visit', async ({ page }) => {
  await login(page);
  await openMatrix(page);
  const hidden = page.getByTestId('hidden-node-shards');
  await expect(hidden).toHaveCount(0);
  // The node rows are virtualized: the model holds all of them, the DOM only the visible ones.
  const nodeCount = async () => (await matrixState(page)).rows - 1; // minus the unassigned row
  expect(await nodeCount()).toBe(200);
  const nodeRows = page.getByTestId('node-row');

  const overview = async (params: string) => {
    const r = await page.request.get(`./api/c/${CLUSTER}/overview?limit=20&${params}`);
    return (await r.json()) as { nodes: Array<{ name: string }>; hidden_node_shards: number };
  };
  const warm = await overview('role=warm');
  expect(warm.nodes.length).toBeGreaterThan(2);
  expect(warm.nodes.length).toBeLessThan(200);

  await roleBtn(page, MATRIX, 'warm').click();
  await expect.poll(nodeCount).toBe(warm.nodes.length);
  await expect(hidden).toBeVisible();
  await expect(hidden).toContainText('hidden by the node filter');
  // node rows follow the unassigned row, in name order
  expect(await nodeRows.first().innerText()).toContain(warm.nodes[0]!.name);
  await shot(page, 'node-type-matrix-warm-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'node-type-matrix-warm-dark');
  await page.emulateMedia({ colorScheme: 'light' });

  // Hint of the matrix buttons.
  await page.locator(`${MATRIX} [data-testid="role-filter"] [data-testid="hint"]`).first().focus();
  await expect(page.locator(`${MATRIX} [data-testid="role-filter"] [data-testid="hint-text"]`)).toContainText('hidden nodes');

  // Fresh on the next visit; the node name box (shared with the Nodes tab) is not touched by the reset.
  await goToTab(page, 'Indices');
  await tab(page, 'Overview').click();
  await waitMatrix(page);
  await expect(roleBtn(page, MATRIX, 'warm')).toHaveAttribute('aria-pressed', 'false');
  await expect(hidden).toHaveCount(0);
  expect(await nodeCount()).toBe(200);

  // Shards <-> Density map are two views with two selections: switching starts fresh as well.
  await roleBtn(page, MATRIX, 'cold').click();
  await page.getByTestId('view-density').click();
  await waitGridComplete(page);
  await expect(roleBtn(page, GRID, 'cold')).toHaveAttribute('aria-pressed', 'false');
  await page.getByTestId('view-shards').click();
  await waitMatrix(page);
  await expect(roleBtn(page, MATRIX, 'cold')).toHaveAttribute('aria-pressed', 'false');
  expect((await cardNames(page)).length).toBeGreaterThan(0);
});
