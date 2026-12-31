import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login, waitForRows } from './helpers';
import { waitGridComplete } from './gridhelpers';
import { waitMatrix } from './overviewhelpers';

/**
 * Regenerates the screenshots of the README (docs/img/*.png, 1440x900) against the mock. It only
 * runs with APERIO_E2E_SCREENSHOTS=1, so a normal e2e run never rewrites the images:
 *
 *   APERIO_E2E_SCREENSHOTS=1 scripts/e2e.sh --only readme-screenshots
 *
 * scripts/e2e.sh runs it three times (APERIO_E2E_SHOTS_SET): on an all-green mock (`--healthy`) for most
 * screens, on a mock with the unhealthy data of `--broken` (red status, findings) for the three Health
 * check images, and on a calm green mock with 2,000 indices and ILM-managed indices for the Force merge
 * advisor. It sets the variable itself. Elements are waited for, never slept on.
 */
test.skip(process.env['APERIO_E2E_SCREENSHOTS'] !== '1', 'set APERIO_E2E_SCREENSHOTS=1 (scripts/e2e.sh --only readme-screenshots)');
test.describe.configure({ mode: 'serial' });

/**
 * `main`: the all-green mock (--healthy); `broken`: the unhealthy mock (--broken) for the Health check images;
 * `fm`: a calm green mock for the Force merge advisor (the advisor holds back while 16 merges run).
 */
const SET = process.env['APERIO_E2E_SHOTS_SET'] ?? 'main';
const SET_OF: Record<string, string> = {
  'force merge advisor': 'fm',
  'health check, light and dark': 'broken',
  'health check: the dated data stream groups': 'broken',
  'allocation: unassigned shards explained': 'broken',
  'force merge: the running merges': 'fm',
};
test.beforeEach(({}, info) => {
  test.skip(SET !== (SET_OF[info.title] ?? 'main'), `not part of the ${SET} set`);
});

const OUT = '../docs/img';
const shot = (page: Page, name: string, clip?: { x: number; y: number; width: number; height: number }) =>
  page.screenshot({ path: `${OUT}/${name}.png`, animations: 'disabled', ...(clip ? { clip } : {}) });

const MOCK = process.env['APERIO_E2E_MOCK'] ?? '';
const MOCK_AUTH = process.env['APERIO_E2E_MOCK_AUTH'] ?? 'elastic:changeme';
async function mock(method: string, path: string, body?: unknown): Promise<void> {
  const init: RequestInit = {
    method,
    headers: { authorization: `Basic ${Buffer.from(MOCK_AUTH).toString('base64')}`, 'content-type': 'application/json' },
  };
  if (body !== undefined) init.body = JSON.stringify(body);
  const res = await fetch(`${MOCK}${path}`, init);
  expect(res.ok, `${method} ${path}`).toBe(true);
}

const noBanner = (page: Page) => expect(page.getByRole('alert')).toHaveCount(0);

const refreshBtn = (page: Page) => page.getByRole('button', { name: 'Refresh', exact: true });
/** Clicks Refresh until `ready()` holds (rates need two samples of the server). */
async function refreshUntil(page: Page, ready: () => Promise<boolean>): Promise<void> {
  await expect
    .poll(
      async () => {
        if (await ready()) return true;
        if (await refreshBtn(page).isEnabled()) await refreshBtn(page).click();
        return await ready();
      },
      { timeout: 90_000, intervals: [500] },
    )
    .toBe(true);
}

/** Waits until the density map canvas holds more than a blank fill (a blank canvas encodes to a tiny image). */
async function waitPainted(page: Page): Promise<void> {
  await expect
    .poll(() => page.locator('canvas').first().evaluate((c) => (c as HTMLCanvasElement).toDataURL().length), { timeout: 30_000 })
    .toBeGreaterThan(20_000);
}

test.beforeEach(async ({ page }) => {
  await login(page);
});

test('overview: shards', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(page.getByTestId('view-shards')).toHaveAttribute('aria-pressed', 'true');
  await waitMatrix(page);
  await expect(page.getByTestId('index-card').first()).toBeVisible();
  await page.mouse.move(720, 5); // park the pointer so no shard tooltip is open
  await noBanner(page);
  await shot(page, 'overview-shards');
});

test('overview: density map, state and indexing rate', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await page.getByTestId('view-density').click();
  await waitGridComplete(page);
  await expect(page.getByTestId('grid-metric')).toHaveValue('state');
  await waitPainted(page);
  await noBanner(page);
  await shot(page, 'overview-grid');

  await page.getByTestId('grid-metric').selectOption('rate');
  await expect(page.getByTestId('grid-metric-legend')).toContainText('Indexing rate', { timeout: 90_000 });
  await waitGridComplete(page);
  await waitPainted(page);
  await noBanner(page);
  await shot(page, 'overview-grid-rate');
});

test('indices list and the settings review', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);
  await expect(page.locator('.count')).toHaveText(/\d+ (of \d+ )?indices/);
  await noBanner(page);
  await shot(page, 'indices');

  await page.getByPlaceholder(/Filter by name/).fill('logs-nginx*');
  await expect(page.locator('.count')).toHaveText(/\d+ of [\d,]+ indices/);
  await waitForRows(page);
  const link = page.locator('.body [role="row"] a.namelink').first();
  const name = (await link.innerText()).trim();
  await link.click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
  await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('index.refresh_interval');
  await page.getByLabel('Setting value').fill('30s');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await expect(page.getByTestId('pending-bar')).toContainText('1 pending change');
  await page.getByRole('button', { name: /Review and apply/ }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.locator('ins')).toHaveText('30s');
  await expect(dialog).toContainText(/Only dynamic settings can be changed/);
  await shot(page, 'index-settings-review');
});

test('top bar: the Data menu and the cluster switcher', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(page.getByTestId('nav')).toBeVisible();
  await page.getByTestId('nav-group-data').click();
  await expect(page.getByRole('menuitem').first()).toBeVisible();
  const items = await page.getByRole('menuitem').allInnerTexts();
  expect(items.length).toBeGreaterThan(4);
  await shot(page, 'menu-data', { x: 0, y: 0, width: 1440, height: 380 });
  await page.keyboard.press('Escape');

  await page.getByTestId('cluster-switcher').click();
  await expect(page.getByTestId('cluster-menu')).toBeVisible();
  await expect(page.getByTestId('cluster-option').first()).toBeVisible();
  await shot(page, 'cluster-switcher', { x: 0, y: 0, width: 1440, height: 360 });
});

test('performance: thread pools with findings, running tasks, hot spots', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Performance');
  await expect(page.getByTestId('ops-view')).toBeVisible();
  await expect(page.getByTestId('pools-cards').locator('li').first()).toBeVisible();
  await expect(page.getByTestId('ops-findings')).toBeVisible();
  await expect(page.getByTestId('ops-findings').locator('li').first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'performance');

  await page.getByTestId('sub-tasks').click();
  await expect(page.getByTestId('tasks-panel')).toBeVisible();
  await expect(page.getByTestId('tasks-row').filter({ hasText: 'indices:data/write/reindex' }).first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'performance-tasks');

  await page.getByTestId('sub-hotspots').click();
  await expect(page.getByTestId('hotspots-panel')).toBeVisible();
  await refreshUntil(page, async () => (await page.getByTestId('hotnodes-wait').count()) === 0 && (await page.getByTestId('hotnodes-row').count()) > 0);
  await expect(page.getByTestId('hotnodes-row').first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'hot-spots');
});

test('health check, light and dark', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Health check');
  await expect(page.getByTestId('health-summary')).toBeVisible();
  await expect(page.getByTestId('health-filter-critical')).toBeVisible();
  await expect(page.locator('[data-testid^="health-check-"]').first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'health-check');

  await page.emulateMedia({ colorScheme: 'dark' });
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  await noBanner(page);
  await shot(page, 'health-check-dark');
});

test('rates: the Nodes and Indices sections', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/ops/rates`);
  await expect(page.getByTestId('rates-panel')).toBeVisible();
  const nodeRows = page.getByTestId('rates-node-row');
  await refreshUntil(page, async () => (await page.getByTestId('rates-wait-note').count()) === 0 && (await nodeRows.count()) > 0);
  await page.getByTestId('rates-sub-indices').click();
  const busiest = page.getByTestId('busiest-row');
  await refreshUntil(page, async () => (await page.getByTestId('busiest-waiting').count()) === 0 && (await busiest.count()) > 0);
  await noBanner(page);
  await shot(page, 'rates');
});

test('health check: the dated data stream groups', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Health check');
  const check = page.getByTestId('health-check-datastream_dated_names');
  await expect(check).toBeVisible();
  const panel = check.getByTestId('dated-panel');
  await expect(panel.getByTestId('dated-row').first()).toBeVisible();
  await noBanner(page);
  // the card of the check starts 12 px below the sticky bars (they end at 120 px), so no row of the check above peeks out under them
  // the group list starts 60 px below the top bars (they end at 120 px), so no line of the text above is cut under them
  const heading = panel.getByText('All groups');
  await heading.scrollIntoViewIfNeeded();
  // (the page scrolls inside the shell below the bars: move that scroller, not the window)
  await heading.evaluate((el) => {
    let box: HTMLElement | null = el.parentElement;
    while (box && !(box.scrollHeight > box.clientHeight && /auto|scroll/.test(getComputedStyle(box).overflowY))) box = box.parentElement;
    const scroller = box ?? document.scrollingElement!;
    scroller.scrollTop += el.getBoundingClientRect().top - 180;
  });
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await shot(page, 'health-check-dated');
});

test('force merge advisor', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Force merge advisor');
  await expect(page.getByTestId('fm-table')).toBeVisible();
  await expect(page.getByTestId('fm-row').first()).toBeVisible();
  await expect(page.getByTestId('fm-summary')).toContainText(/candidates analyzed on this page/);
  // the fragmented indices of the mock sit at fixed places: a name filter brings them to the page. Taken before the second sample: once indexing rates exist the mock's
  // growing counters make every index look written to, and the advisor then holds all of them back
  await page.getByTestId('fm-q').fill('metrics-system-files');
  await expect(page.locator('[data-testid="fm-row"][data-verdict="recommended"]').first()).toBeVisible();
  // an advisory note of the advisor itself is content, not an error banner
  await expect(page.locator('[role="alert"]:not([data-testid^="fm-note-"])')).toHaveCount(0);
  await shot(page, 'force-merge');
});

test('search analysis: live shapes', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Search analysis');
  await expect(page.getByTestId('searchanalysis-view')).toBeVisible();
  await expect(page.getByTestId('shape-row')).toHaveCount(5);
  await noBanner(page);
  await shot(page, 'search-analysis');
});

test('events', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('ap.refreshMs', '5000'));
  await page.goto(`./#/c/${CLUSTER}/events`);
  await expect(page.getByTestId('stream-state')).toHaveAttribute('data-state', 'live');
  const res = await page.request.get(`./api/c/${CLUSTER}/indices?limit=30&q=logs-*&sort=name`);
  const names = ((await res.json()).rows as { name: string }[]).map((r) => r.name).filter((n) => !n.startsWith('.'));
  expect(names.length).toBeGreaterThan(8);
  const [a, b, c] = names.slice(5, 8) as [string, string, string];
  await mock('PUT', '/orders-2026.12.01');
  await mock('PUT', '/orders-2026.12.02');
  await mock('DELETE', `/${a}`);
  await mock('POST', `/${b}/_close`);
  await expect(page.getByRole('listitem').filter({ hasText: `Index ${a} was deleted` })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByRole('listitem').filter({ hasText: `Index ${b} was closed` })).toBeVisible({ timeout: 15_000 });
  await mock('POST', `/${b}/_open`);
  await mock('DELETE', `/${c}`);
  await expect(page.getByRole('listitem').filter({ hasText: `Index ${b} was opened` })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByRole('listitem').filter({ hasText: `Index ${c} was deleted` })).toBeVisible({ timeout: 15_000 });
  await noBanner(page);
  await shot(page, 'events');
});

test('allocation: unassigned shards explained', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Allocation');
  await expect(page.getByTestId('alloc-table')).toBeVisible();
  await expect(page.getByTestId('alloc-summary')).toContainText(/[\d,]+ shards, [\d,]+ unassigned/);
  await expect(page.getByTestId('alloc-row').first()).toBeVisible();
  await page.getByTestId('alloc-row').first().getByTestId('alloc-expand').click();
  await expect(page.getByTestId('alloc-more').first()).toBeVisible();
  await expect(page.getByTestId('alloc-finding').first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'allocation');
});

test('force merge: the running merges', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Force merge advisor');
  const monitor = page.getByTestId('fm-running');
  await expect(monitor.getByRole('heading', { name: 'Running force merges' })).toBeVisible();
  await expect(page.getByTestId('fm-running-row').first()).toBeVisible();
  await expect(page.getByTestId('fm-running-summary')).toContainText(/being force merged/);
  await page.mouse.move(720, 5);
  await monitor.scrollIntoViewIfNeeded();
  await page.evaluate(() => window.scrollBy(0, -140));
  await shot(page, 'force-merge-running');
});

test('nodes: the network columns', async ({ page }) => {
  // wider than the others: the four network columns sit after the CPU, load, and rate columns
  await page.setViewportSize({ width: 1920, height: 900 });
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await expect(page.locator('.count')).toHaveText(/\d+ (of \d+ )?nodes/);
  await page.getByTestId('nodes-net').getByText('Node-to-node', { exact: true }).click();
  await expect(page.getByTestId('nodes-net-note')).toBeVisible();
  // the rates need two samples: the automatic refresh brings them, so poll for the figures
  await expect
    .poll(
      async () => {
        const t = await page.getByTestId('node-net_rx').allInnerTexts();
        return t.length > 0 && t.every((x) => /\/s$/.test(x.trim()));
      },
      { timeout: 90_000, intervals: [500] },
    )
    .toBe(true);
  await page.mouse.move(720, 5);
  await noBanner(page);
  await shot(page, 'nodes-network');
});

test('connect: a failed test connection with the diagnosis', async ({ page }) => {
  // taller than the others: the result runs on to the diagnosis block and its Hint
  await page.setViewportSize({ width: 1440, height: 1196 });
  await page.goto('./#/connect');
  await expect(page.getByRole('heading', { name: 'Connect to a cluster' })).toBeVisible();
  await page.getByTestId(`probe-open-${CLUSTER}`).click();
  await page.getByTestId('probe-username').fill('elastic');
  await page.getByTestId('probe-password').fill('not-the-password');
  await page.getByTestId('probe-run').click();
  const auth = page.getByTestId('probe-stage-auth');
  await expect(auth).toHaveAttribute('data-status', 'failed');
  await expect(auth.getByTestId('diagnosis-fix')).toBeVisible();
  await page.getByTestId('probe-password').fill('');
  await page.getByRole('heading', { name: 'Connect to a cluster' }).click();
  await page.mouse.move(720, 5);
  await shot(page, 'connect-test');
});

test('snapshots: the lifecycle policies (SLM)', async ({ page }) => {
  // wide enough for the Next run column
  await page.setViewportSize({ width: 1680, height: 900 });
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Snapshots');
  await expect(page.getByTestId('snapshots-view')).toBeVisible();
  await page.getByTestId('sub-policies').click();
  await expect(page.getByTestId('slm-policies')).toBeVisible();
  await expect(page.getByTestId('slm-mode')).toHaveText(/RUNNING|STOPPED/);
  await expect(page.getByTestId('slm-policy-count')).toHaveText(/\d+ (of \d+ )?polic/);
  await expect(page.getByTestId('slm-schedule').first()).toBeVisible();
  await page.mouse.move(720, 5);
  await noBanner(page);
  await shot(page, 'slm-policies');
});

test('REST console: endpoint and field name suggestions', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'REST console');
  await expect(page.getByTestId('console')).toBeVisible();
  const path = page.getByTestId('console-path');
  await path.fill('');
  await path.pressSequentially('/_cat/ind');
  await expect(page.getByTestId('console-path-option').first()).toBeVisible();
  await noBanner(page);
  await shot(page, 'console-autocomplete');

  await path.press('Escape');
  await page.getByTestId('console-method').selectOption('GET');
  await path.fill('/explorer-demo/_search');
  const body = page.getByTestId('console-body');
  await expect(body).toHaveAttribute('data-engine', 'codemirror');
  await body.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  // a valid body with the cursor inside a field name, so no syntax error is shown
  await page.keyboard.type('{"query": {"match": {"title": "kibana"}}}');
  for (let i = 0; i < 17; i++) await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Backspace');
  await page.keyboard.type('i');
  await expect(body.locator('.cm-tooltip-autocomplete .cm-completionLabel').filter({ hasText: /^title$/ })).toHaveCount(1);
  await expect(page.getByRole('alert')).toHaveCount(0);
  await shot(page, 'console-fields');
});

test('ILM: the unmanaged filter and the bulk policy dialog', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/ilm/unmanaged`);
  await expect(page.getByTestId('ilm-indices')).toBeVisible();
  await expect(page.getByTestId('ilm-index-count')).toContainText(/[\d,]+ (of [\d,]+ )?(index|indices)/);
  await page.getByTestId('ilm-bulk-open').click();
  await expect(page.getByTestId('ilm-bulk-choose')).toBeVisible();
  const names = ((await (await page.request.get(`./api/c/${CLUSTER}/ilm/policies?limit=50&sort=name`)).json()) as { rows: { name: string }[] }).rows.map((p) => p.name);
  const target = names.find((n) => n === 'ap-hot-warm-delete') ?? names[0]!;
  await page.getByTestId('ilm-bulk-policy-input').fill(target);
  await expect(page.getByTestId('ilm-bulk-policy-option').first()).toBeVisible();
  await page.mouse.move(720, 5);
  await shot(page, 'ilm-bulk-move');
  await page.getByTestId('confirm-cancel').click();
});

test('data streams: the rollover confirmation', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  await expect(page.getByTestId('ds-open').first()).toBeVisible();
  await page.getByTestId('ds-rollover').first().click();
  const dialog = page.getByTestId('ds-rollover-dialog');
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId('ds-rollover-write-index')).toContainText('.ds-');
  await page.getByTestId('ds-rollover-preview').click();
  await expect(page.getByTestId('ds-rollover-preview-result')).toContainText('Dry run');
  await page.mouse.move(720, 5);
  await shot(page, 'data-streams-rollover');
});

test('REST console: suggestions across methods with the method badge', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'REST console');
  await expect(page.getByTestId('console')).toBeVisible();
  await page.getByTestId('console-method').selectOption('PUT');
  const path = page.getByTestId('console-path');
  await path.fill('');
  await path.pressSequentially('/_cat/ind');
  const row = page.getByTestId('console-path-option').filter({ hasText: /^indices/ });
  await expect(row).toHaveCount(1);
  await expect(row.getByRole('img', { name: /Needs method GET/ })).toHaveText('GET');
  await noBanner(page);
  await shot(page, 'console-method-badge');
});

test('nodes: a widened column and the reset bar', async ({ page }) => {
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await expect(page.locator('.count')).toHaveText(/\d+ (of \d+ )?nodes/);
  const handle = page.getByTestId('col-resize-name');
  await expect(handle).toBeVisible();
  const box = await handle.boundingBox();
  if (!box) throw new Error('no resize handle');
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 1; i <= 5; i++) await page.mouse.move(x + (120 * i) / 5, y);
  await page.mouse.up();
  await expect(page.getByTestId('col-reset-all')).toBeVisible();
  await page.mouse.move(720, 5);
  await noBanner(page);
  await shot(page, 'columns-resized');
});
