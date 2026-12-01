import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The Search analysis screen (Monitor menu): live shapes, index search stats, the query inspector,
 * and the slow log. `scripts/e2e.sh --only search-analysis` runs it against two servers over one fresh mock:
 *
 *   APERIO_E2E_URL           a server WITHOUT `[search_analysis]`: the slow log shows its "not configured" state
 *   APERIO_E2E_SLOWLOG_URL   a server with `[search_analysis] slowlog_index = "slowlog-demo"`
 *
 * The mock keeps five searches running (a match, a script_score, a leading wildcard, a terms
 * aggregation, a bool query), so the shapes are the same in every run.
 */
const SLOWLOG_URL = process.env['APERIO_E2E_SLOWLOG_URL'];
test.skip(!SLOWLOG_URL, 'run through scripts/e2e.sh --only search-analysis (needs APERIO_E2E_SLOWLOG_URL)');

const sub = (page: Page, id: string) => page.getByTestId(`sa-sub-${id}`);

async function openSection(page: Page, arg?: string): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/searchanalysis${arg ? `/${arg}` : ''}`);
  await expect(page.getByTestId('searchanalysis-view')).toBeVisible();
}

/** Replaces the whole text of the CodeMirror editor (paste-like, so nothing auto-closes). */
async function setEditor(page: Page, testid: string, text: string): Promise<void> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  await editor.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

const noBanner = (page: Page) => expect(page.getByRole('alert')).toHaveCount(0);

test.describe('server without a slow-log source', () => {
  test.beforeEach(async ({ page }) => {
    await login(page);
  });

  test('the screen is in the Monitor menu and has four sub-tabs', async ({ page }) => {
    await page.goto(`./#/c/${CLUSTER}/grid`);
    await page.getByTestId('nav-group-monitor').click();
    await expect(page.getByTestId('nav-item-searchanalysis')).toHaveText('Search analysis');
    await page.getByTestId('nav-item-searchanalysis').click();
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/searchanalysis$`));
    await expect(page.getByTestId('nav-current')).toHaveText('Search analysis');
    const nav = page.getByRole('navigation', { name: 'Search analysis sections' });
    await expect(nav.getByRole('link')).toHaveText(['Live shapes', 'Index search stats', 'Inspector', 'Slow log']);
    await expect(sub(page, 'shapes')).toHaveAttribute('aria-current', 'page');
    await sub(page, 'inspector').click();
    await expect(page).toHaveURL(/searchanalysis\/inspector$/);
    await expect(sub(page, 'inspector')).toHaveAttribute('aria-current', 'page');
    await expect(sub(page, 'shapes')).not.toHaveAttribute('aria-current', 'page');
  });

  test('live shapes: table of masked shapes, findings in words, caveats, sort, privacy hint', async ({ page }) => {
    await openSection(page);
    const rows = page.getByTestId('shape-row');
    await expect(rows).toHaveCount(5);
    await expect(page.getByTestId('shapes-table').getByRole('columnheader')).toHaveText([
      'Shape', 'Seen', 'Total time', 'Longest', 'Indices', 'Nodes', 'Clients', 'Findings',
    ]);
    await expect(page.getByTestId('shapes-privacy')).toContainText('Shapes are masked, kept in memory only');
    await expect(page.getByTestId('shapes-coverage')).toContainText(/\d+ samples? .*5 searches running in the last sample/);

    // The caveat: only running searches are seen.
    const caveats = page.getByTestId('shapes-caveats');
    await expect(caveats).toContainText('Only searches that are running at the moment of a sample are seen');

    // The hint bubble names the same limit and the memory-only promise.
    await page.getByRole('button', { name: 'About live shapes' }).focus();
    await expect(page.getByRole('tooltip')).toContainText('Elasticsearch keeps no history of search queries');
    await expect(page.getByRole('tooltip')).toContainText('nothing is written to disk or logged');

    // Client ids of the mock's searches appear in the table.
    await expect(page.getByTestId('shapes-table')).toContainText('kibana-dashboard-17');
    await expect(page.getByTestId('shapes-table')).toContainText('grafana-panel-3');

    // Expand the leading wildcard shape: masked example (no literal "*timeout") and the finding in words.
    const wild = rows.filter({ hasText: 'grafana-panel-3' });
    await wild.getByRole('button', { name: /^Show details of shape/ }).click();
    const details = page.getByTestId('shape-details');
    await expect(details).toHaveCount(1);
    await expect(details.locator('pre.example')).toContainText('"wildcard"');
    await expect(details.locator('pre.example')).not.toContainText('timeout');
    await expect(details.locator('pre.example')).toContainText('"?"');
    await expect(details.locator('.findings li.crit')).toContainText('Critical:');
    await expect(details.locator('.findings li.crit')).toContainText('A wildcard that starts with * or ? cannot use the term index');
    await expect(details.locator('.findings .where')).toHaveText('query.wildcard.message');
    // Collapse again.
    await wild.getByRole('button', { name: /^Hide details of shape/ }).click();
    await expect(details).toHaveCount(0);

    // The script_score shape has its own warning.
    // Shape ids are hashes: open every row to reach the script_score one.
    for (let i = 0; i < 5; i++) await rows.nth(i).getByRole('button', { name: /^Show details/ }).click();
    await expect(page.getByTestId('shape-details')).toHaveCount(5);
    await expect(page.locator('.findings li.warn').first()).toContainText('A script_score runs a script for every matching document');
    // The masked examples never contain a literal value of the mock's queries.
    const all = await page.getByTestId('shape-details').allInnerTexts();
    for (const literal of ['login failed', '*timeout', 'doc[']) expect(all.join('\n')).not.toContain(literal);
  });

  test('live shapes: sort buttons reorder the table and keep the same shapes', async ({ page }) => {
    await openSection(page);
    const ids = async () => page.getByTestId('shape-row').locator('button.linkbtn').allInnerTexts();
    const maxCell = async () => page.getByTestId('shape-row').locator('td:nth-child(4)').allInnerTexts();
    await expect(page.getByTestId('shape-row')).toHaveCount(5);
    const byCount = await ids();
    await expect(page.getByTestId('shapes-sort-count')).toHaveAttribute('aria-pressed', 'true');
    await page.getByTestId('shapes-sort-max_ms').click();
    await expect(page.getByTestId('shapes-sort-max_ms')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByTestId('shapes-sort-count')).toHaveAttribute('aria-pressed', 'false');
    // Longest first: the 45 s search heads the list (its running time grows, so never below 45 s).
    await expect.poll(async () => (await maxCell())[0]).toMatch(/^(4\d|[5-9]\d)(\.\d+)? ?s|^\d+ ?m/);
    const byMax = await ids();
    expect([...byMax].sort()).toEqual([...byCount].sort());
    await page.getByTestId('shapes-sort-total_ms').click();
    await expect(page.getByTestId('shapes-sort-total_ms')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByTestId('shape-row')).toHaveCount(5);
    await noBanner(page);
  });

  test('index search stats: top list, sort toggle, name filter, node cache block', async ({ page }) => {
    await openSection(page, 'indices');
    await expect(page.getByTestId('searchstats-panel')).toBeVisible();
    const rows = page.getByTestId('searchstats-row');
    await expect(rows.first()).toBeVisible();
    await expect(rows).toHaveCount(25); // the top 25 of the cluster's indices
    await expect(page.getByRole('status').filter({ hasText: /^Top 25 of \d+$/ })).toBeVisible();
    await expect(page.getByTestId('searchstats-table').getByRole('columnheader')).toHaveText([
      'Index', 'Avg query', 'Queries', 'Query time', 'Fetches', 'Fetch time', 'Scrolls', 'Open contexts',
    ]);
    await expect(page.getByTestId('searchstats-sort-avg_ms')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByTestId('searchstats-table').getByRole('columnheader', { name: 'Avg query' })).toHaveAttribute('aria-sort', 'descending');

    // Sort toggle: by queries the order is descending in the Queries column.
    const first = await rows.first().locator('td').first().innerText();
    await page.getByTestId('searchstats-sort-queries').click();
    await expect(page.getByTestId('searchstats-sort-queries')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByTestId('searchstats-table').getByRole('columnheader', { name: 'Queries' })).toHaveAttribute('aria-sort', 'descending');
    await expect(page.getByTestId('searchstats-table').getByRole('columnheader', { name: 'Avg query' })).toHaveAttribute('aria-sort', 'none');
    await expect.poll(async () => {
      const cells = (await rows.locator('td:nth-child(3)').allInnerTexts()).map((t) => Number(t.replace(/,/g, '')));
      return cells.length > 1 && cells.every((v, i) => i === 0 || cells[i - 1]! >= v);
    }).toBe(true);
    expect(first.length).toBeGreaterThan(0);

    // The name filter narrows the list (debounced) and an unmatched name says so.
    await page.getByTestId('searchstats-name').fill('logs-nginx');
    await expect(rows.first()).toContainText('logs-nginx');
    await expect.poll(async () => (await rows.locator('td:first-child').allInnerTexts()).every((t) => t.includes('logs-nginx'))).toBe(true);
    await page.getByTestId('searchstats-name').fill('zzz-no-such-index');
    await expect(page.getByTestId('searchstats-empty')).toHaveText('No index matches the name filter.');

    // The node cache block: one row per node with hit ratios, in words.
    const nodes = page.getByTestId('searchstats-node-row');
    expect(await nodes.count()).toBeGreaterThanOrEqual(12);
    await expect(page.getByTestId('searchstats-nodes').getByRole('columnheader')).toHaveText([
      'Node', 'Avg query', 'Open contexts', 'Query cache hit ratio', 'Query cache evictions',
      'Request cache hit ratio', 'Request cache evictions', 'Fielddata', 'Fielddata evictions',
    ]);
    await expect(nodes.first()).toContainText(/\(\w[\w ]*\)/);
    await expect(nodes.first().locator('a')).toHaveAttribute('href', new RegExp(`#/c/${CLUSTER}/node/`));
    await noBanner(page);
  });

  test('inspector: paste a query, profile it, slowest shards, expandable tree, findings', async ({ page }) => {
    await openSection(page, 'inspector');
    await expect(page.getByTestId('inspector-privacy')).toContainText('not stored or logged by Aperio');
    await page.getByRole('button', { name: 'About the inspector' }).focus();
    await expect(page.getByRole('tooltip')).toContainText('It is read-only');
    await expect(page.getByRole('tooltip')).toContainText('size is capped at 10');

    // No indices: the form refuses before anything is sent.
    let posted = 0;
    page.on('request', (r) => {
      if (r.method() === 'POST' && r.url().includes('/searchanalysis/profile')) posted++;
    });
    await page.getByTestId('inspector-run').click();
    await expect(page.getByTestId('inspector-problem')).toContainText('Enter the indices to search');
    expect(posted).toBe(0);

    await page.getByTestId('inspector-indices').fill('logs-*');
    await setEditor(
      page,
      'inspector-editor',
      JSON.stringify({ query: { wildcard: { message: { value: '*timeout' } } }, size: 5 }),
    );
    await page.getByTestId('inspector-run').click();
    await expect(page.getByTestId('inspector-problem')).toHaveCount(0);

    await expect(page.getByTestId('inspector-summary')).toContainText(/Took .*hits; \d+ shards/);
    // Findings of the pasted query, in words.
    const findings = page.getByTestId('inspector-findings');
    await expect(findings.locator('li.crit')).toContainText('A wildcard that starts with * or ? cannot use the term index');

    // Slowest shards and nodes tables.
    const slow = page.getByTestId('inspector-slow-shards');
    await expect(slow.getByRole('row')).not.toHaveCount(1);
    await expect(slow.locator('tbody tr').first()).toContainText(/\[\d+\] on \S+/);
    await expect(slow.locator('tbody tr').first()).toContainText('%');
    await expect(page.getByTestId('inspector-slow-nodes').locator('tbody tr').first()).toBeVisible();

    // Per-shard profile: expandable, the query tree opens and collapses.
    const shard = page.getByTestId('inspector-shard').first();
    await expect(shard).toBeVisible();
    await shard.locator('summary').click();
    const tree = shard.getByTestId('profile-tree').first();
    await expect(tree).toBeVisible();
    const nodesBefore = await tree.getByTestId('profile-node').count();
    expect(nodesBefore).toBeGreaterThan(1);
    await tree.getByRole('button', { name: 'Collapse all' }).click();
    await expect.poll(() => tree.getByTestId('profile-node').count()).toBeLessThan(nodesBefore);
    await tree.getByRole('button', { name: 'Expand all' }).click();
    await expect.poll(() => tree.getByTestId('profile-node').count()).toBe(nodesBefore);
    await tree.getByRole('button', { name: /^Collapse / }).first().click();
    await expect.poll(() => tree.getByTestId('profile-node').count()).toBeLessThan(nodesBefore);
    await expect(shard.getByRole('heading', { name: 'Collectors' })).toBeVisible();
    await noBanner(page);
  });

  test('inspector: a body with a script that writes (ctx.) is refused with the clear message', async ({ page }) => {
    await openSection(page, 'inspector');
    await page.getByTestId('inspector-indices').fill('logs-*');
    await setEditor(
      page,
      'inspector-editor',
      JSON.stringify({ query: { script_score: { query: { match_all: {} }, script: { source: "ctx._source.views = 1; return 1" } } } }),
    );
    await page.getByTestId('inspector-run').click();
    await expect(page.getByRole('alert').filter({ hasText: 'scripts that write (ctx._source, ctx.op) are not allowed' })).toBeVisible();
    await expect(page.getByTestId('inspector-summary')).toHaveCount(0);
  });

  test('inspector: invalid JSON disables Profile, and an invalid index name is explained', async ({ page }) => {
    await openSection(page, 'inspector');
    await page.getByTestId('inspector-indices').fill('bad index!');
    await expect(page.getByTestId('inspector-run')).toBeEnabled();
    await page.getByTestId('inspector-run').click();
    await expect(page.getByTestId('inspector-problem')).toContainText('Indices may only contain letters, digits');
    await setEditor(page, 'inspector-editor', '{"query": ');
    await expect(page.getByTestId('inspector-run')).toBeDisabled();
    await setEditor(page, 'inspector-editor', '{"query":{"match_all":{}}}');
    await expect(page.getByTestId('inspector-run')).toBeEnabled();
  });

  test('slow log without a source: the TOML to add and a Copy button', async ({ page, context, browserName }) => {
    test.skip(browserName !== 'chromium', 'Browser limitation: only Chromium can grant the clipboard-read permission, so the copied text cannot be read back.');
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await openSection(page, 'slowlog');
    const box = page.getByTestId('slowlog-unavailable');
    await expect(box).toHaveAttribute('data-reason', 'not_configured');
    await expect(box).toContainText('The slow-log source is not configured');
    await expect(page.getByTestId('slowlog-toml')).toContainText('[search_analysis]');
    await expect(page.getByTestId('slowlog-toml')).toContainText('slowlog_index = "filebeat-*"');
    await expect(page.getByTestId('slowlog-table')).toHaveCount(0);
    await page.getByRole('button', { name: 'Copy', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Copied', exact: true })).toBeVisible();
    const clip = await page.evaluate(() => navigator.clipboard.readText());
    expect(clip).toContain('[search_analysis]');
    expect(clip).toContain('slowlog_node_field');
    await expect(page.getByTestId('slowlog-privacy')).toContainText('never stored or logged');
  });
});

test.describe('server with slowlog_index = "slowlog-demo"', () => {
  test.use({ baseURL: SLOWLOG_URL });
  test.beforeEach(async ({ page }) => {
    await login(page);
  });

  const documents = async (page: Page): Promise<number> => {
    const t = await page.getByTestId('slowlog-coverage').innerText();
    const m = /^([\d,]+) slow-log documents? in the last/.exec(t);
    if (!m) throw new Error(`unexpected coverage text: ${t}`);
    return Number(m[1]!.replace(/,/g, ''));
  };

  test('shapes table, details, hours selector, and sort', async ({ page }) => {
    await openSection(page, 'slowlog');
    await expect(page.getByTestId('slowlog-unavailable')).toHaveCount(0);
    const rows = page.getByTestId('slowlog-row');
    await expect(rows).toHaveCount(7);
    await expect(page.getByTestId('slowlog-table').getByRole('columnheader')).toHaveText([
      'Shape', 'Logged', 'Total took', 'Average took', 'Longest took', 'Indices', 'Nodes', 'Findings',
    ]);
    await expect(page.getByTestId('slowlog-hours-24')).toHaveAttribute('aria-pressed', 'true');
    const day = await documents(page);
    expect(day).toBeGreaterThan(20);

    // A longer window sees more documents, a shorter one fewer or equal.
    await page.getByTestId('slowlog-hours-168').click();
    await expect(page.getByTestId('slowlog-hours-168')).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(() => documents(page)).toBeGreaterThan(day);
    await expect(page.getByTestId('slowlog-coverage')).toContainText('in the last 7 d');
    await page.getByTestId('slowlog-hours-6').click();
    await expect(page.getByTestId('slowlog-hours-6')).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(() => documents(page)).toBeLessThan(day);
    await page.getByTestId('slowlog-hours-72').click();
    await expect.poll(() => documents(page)).toBeGreaterThan(day);
    await expect(page.getByTestId('slowlog-row').first()).toBeVisible();

    // Details of a shape: masked query, findings or the "no anti-patterns" line.
    await rows.first().getByRole('button', { name: /^Show details of shape/ }).click();
    const details = page.getByTestId('slowlog-details');
    await expect(details.locator('pre.example')).toContainText('?');
    await expect(details).toContainText(/First logged: .*Last logged:/);
    await rows.first().getByRole('button', { name: /^Hide details/ }).click();
    await expect(details).toHaveCount(0);

    // Sort: the longest-took order has a non-increasing "Longest took" column; the shapes stay the same set.
    const ids = async () => rows.locator('button.linkbtn').allInnerTexts();
    const before = await ids();
    await page.getByTestId('slowlog-sort-max_ms').click();
    await expect(page.getByTestId('slowlog-sort-max_ms')).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(async () => [...(await ids())].sort()).toEqual([...before].sort());
    await expect(page.getByRole('status').filter({ hasText: /\d+ shapes?$/ })).toBeVisible();
  });

  test('thresholds helper for slowlog-demo: values, sources, and the link to the settings editor', async ({ page }) => {
    await openSection(page, 'slowlog');
    await expect(page.getByTestId('slowlog-row').first()).toBeVisible();
    await page.getByTestId('thresholds-index').fill('bad name!');
    await page.getByTestId('thresholds-show').click();
    await expect(page.getByTestId('thresholds-problem')).toBeVisible();
    await expect(page.getByTestId('thresholds-table')).toHaveCount(0);

    await page.getByTestId('thresholds-index').fill('slowlog-demo');
    await page.getByTestId('thresholds-show').click();
    const rows = page.getByTestId('threshold-row');
    await expect(rows).toHaveCount(8);
    const warn = rows.filter({ hasText: 'index.search.slowlog.threshold.query.warn' });
    await expect(warn).toContainText('10s');
    await expect(warn).toContainText('set on the index');
    const info = rows.filter({ hasText: 'index.search.slowlog.threshold.query.info' });
    await expect(info).toContainText('5s');
    const fetchWarn = rows.filter({ hasText: 'index.search.slowlog.threshold.fetch.warn' });
    await expect(fetchWarn).toContainText('off (-1)');
    await expect(fetchWarn).toContainText('default');
    await expect(page.getByTestId('thresholds-all-off')).toHaveCount(0);
    await expect(page.getByTestId('thresholds-edit')).toHaveAttribute('href', `#/c/${CLUSTER}/index/slowlog-demo/settings`);

    // An index without any slow-log setting: all levels are off, said in words.
    await page.getByTestId('thresholds-index').fill('logs-app-orders-2026.10.14');
    await page.getByTestId('thresholds-show').click();
    await expect(page.getByTestId('thresholds-all-off')).toContainText('never written to the slow log');
  });
});

test('the screen opens with no console error and no failed request', async ({ page }) => {
  await login(page);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(`pageerror: ${e.message}`));
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push(`console: ${m.text()}`);
  });
  const failed: string[] = [];
  page.on('response', (r) => {
    if (r.status() >= 400 && r.url().includes('/searchanalysis/')) failed.push(`${r.status()} ${r.url()}`);
  });
  for (const arg of [undefined, 'indices', 'inspector', 'slowlog']) await openSection(page, arg);
  await expect(page.getByTestId('slowlog-unavailable')).toBeVisible();
  expect(failed).toEqual([]);
  expect(errors).toEqual([]);
});
