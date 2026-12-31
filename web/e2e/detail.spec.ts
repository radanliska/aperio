import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login, waitForRows } from './helpers';

/**
 * Stage 4: index detail, index settings editor, cluster settings, Cat browser, node detail.
 * Runs against the 50k/200 mock (see web/README.md). Screenshots go to e2e/screenshots/.
 */

const SHOT = 'e2e/screenshots';

/** Opens the index list, filters by a glob, and clicks the first index link. Returns the index name. */
async function openFirstIndex(page: Page, glob = 'logs-nginx*'): Promise<string> {
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);
  await page.getByPlaceholder(/Filter by name/).fill(glob);
  await expect.poll(async () => (await page.locator('.count').innerText()).replace(/,/g, '')).toMatch(/^\d+ of 50\d{3} indices/);
  await waitForRows(page);
  const link = page.locator('.body [role="row"] a.namelink').first();
  const name = (await link.innerText()).trim();
  await link.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/`));
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
  return name;
}

async function setDark(page: Page, dark: boolean): Promise<void> {
  await page.emulateMedia({ colorScheme: dark ? 'dark' : 'light' });
}

test('index detail: header, settings, mappings, stats, shards each load lazily', async ({ page }) => {
  const requests: string[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (u.pathname.includes('/indices/') || u.pathname.endsWith('/shards')) requests.push(u.pathname + u.search);
  });
  await login(page);
  const name = await openFirstIndex(page);

  // Header: health, status, summary facts, back link.
  await expect(page.getByLabel('Index summary')).toContainText('Primaries');
  await expect(page.getByRole('link', { name: /All indices/ })).toBeVisible();

  // Settings is the default sub-tab: loaded alone.
  await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
  expect(requests.filter((r) => r.includes('sections=')).every((r) => r.includes('sections=settings'))).toBe(true);
  await page.screenshot({ path: `${SHOT}/index-settings.png` });

  // Mappings: tree, search, collapse, copy.
  await page.getByRole('tab', { name: 'Mappings' }).click();
  const tree = page.getByRole('list', { name: 'Mapping fields' });
  await expect(tree).toContainText('@timestamp');
  await expect(page.getByText(/\d+ fields, /)).toBeVisible();
  await page.getByRole('button', { name: /Expand host/ }).click();
  await expect(tree).toContainText('host.name'.split('.')[1]!);
  await page.getByPlaceholder('Search field names and types').fill('keyword');
  await expect(page.getByText(/\d+\+? matching/)).toBeVisible();
  await page.screenshot({ path: `${SHOT}/index-mappings.png` });
  await page.getByPlaceholder('Search field names and types').fill('no-such-field-xyz');
  await expect(page.getByText(/No field matches/)).toBeVisible();
  await page.getByPlaceholder('Search field names and types').fill('');
  await page.getByRole('button', { name: 'Copy JSON' }).click();
  await expect(page.getByText(/Copied the mappings|Copying is blocked/)).toBeVisible();

  // Stats: grouped numbers, primaries and total.
  await page.getByRole('tab', { name: 'Stats' }).click();
  await expect(page.getByRole('heading', { name: 'Indexing' })).toBeVisible();
  await expect(page.getByRole('columnheader', { name: 'Primaries' }).first()).toBeVisible();
  await expect(page.getByRole('row', { name: /Store size/ }).first()).toContainText(/\d+(\.\d+)? (GB|MB|TB|KB)/);
  await page.screenshot({ path: `${SHOT}/index-stats.png` });

  // Shards panel.
  await page.getByRole('tab', { name: 'Shards' }).click();
  const shards = page.getByRole('list', { name: 'Shards' });
  await expect(shards.getByRole('listitem').first()).toContainText(/primary|replica/);
  await expect(shards.locator('a[href*="/node/"]').first()).toBeVisible();
  await page.screenshot({ path: `${SHOT}/index-shards.png` });

  // Each section was requested separately; stats and mappings only after their tabs opened.
  const sections = requests.filter((r) => r.includes('sections=')).map((r) => /sections=([a-z,]+)/.exec(r)![1]);
  expect(sections.slice(0, 3)).toEqual(['settings', 'mappings', 'stats']);
  expect(requests.some((r) => r.includes(`/shards?index=${encodeURIComponent(name)}`))).toBe(true);

  // Back link.
  await page.getByRole('link', { name: /All indices/ }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/indices$`));
});

test('index settings: stage, review diff, apply, reset; ES refusals are shown verbatim', async ({ page }) => {
  await login(page);
  const name = await openFirstIndex(page);
  const settings = page.getByRole('list', { name: 'Settings' });
  await expect(settings).toContainText('index.number_of_replicas');

  // Final settings are read-only.
  const shardsRow = settings.getByRole('listitem').filter({ hasText: 'index.number_of_shards' });
  await expect(shardsRow.getByText('read-only')).toBeVisible();
  await expect(shardsRow.getByRole('button', { name: /Edit/ })).toHaveCount(0);

  // Add a dynamic setting, review, apply.
  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('index.refresh_interval');
  await page.getByLabel('Setting value').fill('30s');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await expect(page.getByTestId('pending-bar')).toContainText('1 pending change');
  await page.getByRole('button', { name: /Review and apply/ }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('index.refresh_interval');
  await expect(dialog.locator('ins')).toHaveText('30s');
  await expect(dialog).toContainText('not set');
  await expect(dialog).toContainText(/Only dynamic settings can be changed/);
  await page.screenshot({ path: `${SHOT}/index-settings-review.png` });
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(dialog).toBeHidden();
  const row = settings.getByRole('listitem').filter({ hasText: 'index.refresh_interval' });
  await expect(row).toContainText('30s');
  await expect(row.locator('.tag')).toHaveText('set');
  await expect(page.getByText(/Applied 1 change/)).toBeVisible();

  // Edit an existing value inline, then undo it before sending.
  await row.getByRole('button', { name: /^Edit index.refresh_interval/ }).click();
  await page.getByLabel('New value of index.refresh_interval').fill('5s');
  await page.getByLabel('New value of index.refresh_interval').press('Enter');
  await expect(row.locator('del')).toHaveCount(0); // staged values use <code class=del>
  await expect(row).toContainText('30s');
  await expect(row).toContainText('5s');
  await expect(page.getByTestId('pending-bar')).toContainText('1 pending change');
  await row.getByRole('button', { name: /Undo staged change/ }).click();
  await expect(page.getByTestId('pending-bar')).toHaveCount(0);

  // A non-dynamic setting: ES refuses, its reason is shown verbatim and nothing is applied.
  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('index.codec');
  await page.getByLabel('Setting value').fill('best_compression');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  await expect(dialog).toContainText(/Not dynamic/); // client-side hint before sending
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(dialog.getByRole('alert')).toContainText('Elasticsearch rejected the change');
  await expect(dialog.getByRole('alert')).toContainText(/non dynamic settings/i);
  await expect(dialog.getByRole('alert')).toContainText('Nothing was changed');
  await page.screenshot({ path: `${SHOT}/index-settings-error.png` });
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
  await page.getByRole('button', { name: 'Discard all' }).click();

  // Reset the setting we added (null) and see it disappear.
  await page.getByPlaceholder('Search keys and values').fill('refresh_interval');
  await row.getByRole('button', { name: /^Reset index.refresh_interval/ }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  await expect(dialog).toContainText('default');
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(dialog).toBeHidden();
  await expect(settings.getByRole('listitem').filter({ hasText: 'index.refresh_interval' })).toHaveCount(0);

  // Defaults on demand.
  await page.getByPlaceholder('Search keys and values').fill('');
  await page.getByLabel(/Show defaults/).check();
  await expect(settings).toContainText('index.max_result_window');
  expect(name.length).toBeGreaterThan(0);
});

test('index detail: closed index explains missing stats; a 403 on one section leaves the others working', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);
  await page.getByRole('group', { name: 'Status filter' }).getByRole('button', { name: 'close' }).click();
  await expect.poll(async () => (await page.locator('.count').innerText()).replace(/,/g, '')).toMatch(/^\d+ of 50\d{3} indices/);
  await waitForRows(page);
  await page.locator('.body [role="row"] a.namelink').first().click();
  await expect(page.getByTestId('closed-badge')).toBeVisible();
  await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
  await page.getByRole('tab', { name: 'Stats' }).click();
  await expect(page.getByTestId('closed-note')).toContainText('closed');
  await page.screenshot({ path: `${SHOT}/index-closed.png` });

  // A 403 on mappings only (faked at the browser; the mock has no read faults).
  await page.route(/\/indices\/[^/]+\?.*sections=mappings/, (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        name: 'x',
        closed: null,
        mappings: {
          error: {
            kind: 'forbidden',
            message: 'action [indices:admin/mappings/get] is unauthorized',
            es: { status: 403, type: 'security_exception', reason: 'unauthorized', privilege: 'view_index_metadata' },
          },
        },
      }),
    }),
  );
  await page.getByRole('tab', { name: 'Mappings' }).click();
  const panel = page.locator('#panel');
  await expect(panel.getByRole('alert')).toContainText('Insufficient permissions');
  await expect(panel.getByRole('alert')).toContainText('view_index_metadata');
  await page.screenshot({ path: `${SHOT}/index-403.png` });
  // The other sections still work.
  await page.getByRole('tab', { name: 'Settings' }).click();
  await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
  await page.getByRole('tab', { name: 'Shards' }).click();
  await expect(page.getByText(/No shards are allocated|primary|replica/).first()).toBeVisible();
});

test('index mappings: a huge mapping stays virtualized and responsive; a truncated one is explained', async ({ page, browserName }) => {
  test.skip(browserName !== 'chromium', 'Browser limitation: the heap reading uses the Chromium DevTools protocol, which Firefox and WebKit do not offer.');
  await page.addInitScript(() => {
    const w = window as unknown as { __long: number[] };
    w.__long = [];
    new PerformanceObserver((l) => l.getEntries().forEach((e) => w.__long.push(e.duration))).observe({ type: 'longtask', buffered: true });
  });
  await login(page);
  const FIELDS = 40_000;
  const props: Record<string, unknown> = {};
  for (let i = 0; i < FIELDS; i++) props[`field_${i}`] = { type: i % 2 ? 'keyword' : 'long' };
  props['obj'] = { properties: Object.fromEntries(Array.from({ length: 3000 }, (_, i) => [`inner_${i}`, { type: 'text', fields: { keyword: { type: 'keyword' } } }])) };
  const huge = { name: 'x', closed: null, mappings: { data: { mappings: { properties: props }, field_count: FIELDS + 6000, size_bytes: 5_000_000, truncated: false } } };
  await page.route(/\/indices\/[^/]+\?.*sections=mappings/, (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(huge) }));
  await openFirstIndex(page);
  await page.getByRole('tab', { name: 'Mappings' }).click();
  const tree = page.getByRole('list', { name: 'Mapping fields' });
  await expect(tree).toContainText('field_0');
  expect(await tree.getByRole('listitem').count()).toBeLessThan(80);
  await tree.evaluate((el) => (el.scrollTop = el.scrollHeight));
  await expect(tree).toContainText('obj');
  await page.getByRole('button', { name: /Expand obj/ }).click();
  await page.getByPlaceholder('Search field names and types').fill('inner_29');
  await expect(page.getByText(/\d+\+? matching/)).toBeVisible();
  await expect(tree).toContainText('inner_29');
  const long = await page.evaluate(() => (window as unknown as { __long: number[] }).__long);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Performance.enable');
  await cdp.send('HeapProfiler.collectGarbage');
  const heap = (await cdp.send('Performance.getMetrics')).metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
  console.log(
    `huge mapping: ${FIELDS + 3000} fields, long tasks ${long.length}, worst ${Math.max(0, ...long).toFixed(0)} ms, JS heap ${(heap / 1048576).toFixed(1)} MB`,
  );
  expect(heap).toBeLessThan(100 * 1024 * 1024);
  expect(Math.max(0, ...long)).toBeLessThan(50);

  // Truncated mapping: explanation, no tree.
  await page.unroute(/\/indices\/[^/]+\?.*sections=mappings/);
  await page.route(/\/indices\/[^/]+\?.*sections=mappings/, (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ name: 'x', closed: null, mappings: { data: { mappings: null, field_count: 300000, size_bytes: 20_000_000, truncated: true } } }),
    }),
  );
  await page.reload();
  await page.getByRole('tab', { name: 'Mappings' }).click();
  await expect(page.getByText('The mappings are too large to show.')).toBeVisible();
  await expect(page.getByText(/300,000 fields/)).toBeVisible();
  await page.screenshot({ path: `${SHOT}/index-mappings-truncated.png` });
});

test('cluster settings: add, review (with acknowledgement), apply, reset; all settings in one request', async ({ page }) => {
  const defaultsRequested: string[] = [];
  page.on('request', (r) => r.url().includes('defaults=true') && defaultsRequested.push(r.url()));
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/settings`);
  await expect(page.getByRole('heading', { name: 'Cluster settings' })).toBeVisible();
  await expect(page.getByTestId('cs-target-note')).toContainText('survive a full cluster restart');
  await expect.poll(() => defaultsRequested.length).toBe(1); // all settings come with one request

  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('cluster.routing.allocation.node_concurrent_recoveries');
  await page.getByLabel('Setting value').fill('4');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('cluster-wide');
  const apply = dialog.getByRole('button', { name: /Apply change/ });
  await expect(apply).toBeDisabled(); // needs the acknowledgement
  await page.screenshot({ path: `${SHOT}/cluster-settings-review.png` });
  await dialog.getByLabel(/I understand/).check();
  await apply.click();
  await expect(dialog).toBeHidden();
  const row = page.locator('[data-key="cluster.routing.allocation.node_concurrent_recoveries"]');
  await expect(row.getByLabel('cluster.routing.allocation.node_concurrent_recoveries', { exact: true })).toHaveValue('4');
  await expect(row.getByTestId('cs-source')).toHaveText('persistent');
  await page.screenshot({ path: `${SHOT}/cluster-settings.png` });

  // Reset.
  await row.getByRole('button', { name: /^Reset / }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  await dialog.getByLabel(/I understand/).check();
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(dialog).toBeHidden();
  await expect(row.getByTestId('cs-source')).toHaveText('default'); // back to the default value
});

test('cat: pick APIs, sort, filter, remember the API, page deep into shards on 50k/200', async ({ page, browserName }) => {
  test.skip(browserName !== 'chromium', 'Browser limitation: the heap reading uses the Chromium DevTools protocol, which Firefox and WebKit do not offer.');
  test.setTimeout(240_000);
  await page.addInitScript(() => {
    const w = window as unknown as { __long: number[] };
    w.__long = [];
    new PerformanceObserver((l) => l.getEntries().forEach((e) => w.__long.push(e.duration))).observe({ type: 'longtask', buffered: true });
  });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/cat`);
  const select = page.getByTestId('cat-api');
  await expect(select.locator('option')).toHaveCount(21);
  const rows = page.locator('.body [role="row"]');
  const count = page.getByTestId('cat-count');

  // Small APIs.
  for (const api of ['health', 'nodes', 'thread_pool']) {
    await select.selectOption(api);
    await expect(rows.first()).toBeVisible();
    await expect(page.getByRole('table', { name: `_cat/${api}` })).toBeVisible();
  }
  await page.screenshot({ path: `${SHOT}/cat-thread-pool.png` });

  // Remembered across reloads.
  await select.selectOption('shards');
  await expect(count).toHaveText(/329,150 rows|\d+ rows/);
  await page.reload();
  await expect(select).toHaveValue('shards');

  // Numeric column: right-aligned, sorted numerically (descending first) by the server.
  const docs = page.getByRole('columnheader', { name: /^docs/i });
  await expect(rows.first()).toBeVisible();
  await expect(docs).toHaveCSS('text-align', 'right');
  await docs.getByRole('button').click();
  await expect(docs).toHaveAttribute('aria-sort', 'descending');
  const docsIdx = await page.getByRole('columnheader').evaluateAll((els) => els.findIndex((e) => /^docs/i.test(e.textContent?.trim() ?? '')));
  await expect
    .poll(async () => {
      const cells = await page.locator(`.body [role="row"] [role="cell"]:nth-child(${docsIdx + 1})`).allInnerTexts();
      const nums = cells.map((t) => Number(t)).filter((n) => !Number.isNaN(n));
      return nums.length > 5 && nums.every((n, i) => i === 0 || nums[i - 1]! >= n);
    })
    .toBe(true);

  // Filter across cells.
  const total = Number((await count.innerText()).replace(/,/g, '').match(/(\d+)/)![1]);
  await page.getByPlaceholder(/Filter rows/).fill('logs-nginx');
  await expect.poll(async () => Number((await count.innerText()).replace(/,/g, '').match(/^(\d+)/)![1])).toBeLessThan(total);
  await expect(rows.first()).toContainText('logs-nginx');
  await page.getByPlaceholder(/Filter rows/).fill('');
  await expect.poll(async () => Number((await count.innerText()).replace(/,/g, '').match(/^(\d+)/)![1])).toBe(total);

  // Page deep: jump around the whole table.
  const scroller = page.locator('.scroller');
  for (const r of [0.5, 0.99, 0.25, 0.8, 0.05, 0.6]) {
    await scroller.evaluate((el, ratio) => (el.scrollTop = (el.scrollHeight - el.clientHeight) * ratio), r);
    await expect.poll(async () => page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)').count()).toBeGreaterThan(5);
  }
  // Then scroll through a long stretch frame by frame.
  const frames = await scroller.evaluate(async (el) => {
    const max = el.scrollHeight - el.clientHeight;
    const deltas: number[] = [];
    let last = performance.now();
    for (let i = 0; i < 400; i++) {
      el.scrollTop = Math.min(max, el.scrollTop + 1500);
      await new Promise((r) => requestAnimationFrame(() => r(null)));
      const now = performance.now();
      deltas.push(now - last);
      last = now;
    }
    deltas.sort((x, y) => x - y);
    return { p95: deltas[Math.floor(deltas.length * 0.95)] ?? 0, worst: deltas[deltas.length - 1] ?? 0 };
  });
  console.log(`cat/shards 400 frames of 1500 px: frame p95 ${frames.p95.toFixed(1)} ms, worst ${frames.worst.toFixed(1)} ms`);
  await page.screenshot({ path: `${SHOT}/cat-shards.png` });

  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  const heap = metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
  const long = await page.evaluate(() => (window as unknown as { __long: number[] }).__long);
  const worst = Math.max(0, ...long);
  console.log(`cat/shards deep paging: heap ${(heap / 1048576).toFixed(1)} MB, long tasks ${long.length}, worst ${worst.toFixed(0)} ms`);
  expect(heap).toBeLessThan(100 * 1024 * 1024);
  expect(worst).toBeLessThan(50);

  // The table follows the global refresh interval (and the Refresh button).
  const catRequests: string[] = [];
  page.on('request', (r) => r.url().includes('/cat/') && catRequests.push(r.url()));
  await page.getByLabel('Refresh interval').selectOption({ label: 'Every 5 s' });
  await expect.poll(() => catRequests.length, { timeout: 15_000 }).toBeGreaterThan(0);
  const afterTick = catRequests.length;
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect.poll(() => catRequests.length).toBeGreaterThan(afterTick);
  await page.getByLabel('Refresh interval').selectOption({ label: 'Every 10 s' });

  // The truncation banner is shown when the server says so (the mock has fewer than 200k shard rows).
  await page.route(/\/cat\/indices\?/, async (route) => {
    const res = await route.fetch({ headers: { ...route.request().headers(), 'accept-encoding': 'identity' } });
    const body = await res.json();
    body.truncated = true;
    await route.fulfill({ response: res, json: body });
  });
  await select.selectOption('indices');
  await expect(page.getByTestId('cat-truncated')).toContainText('1,000,000');
});

test('node detail from the node list: gauges, thread pools, GC, breakers, info', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await waitForRows(page);
  const link = page.locator('.body [role="row"] a.namelink').first();
  const name = (await link.innerText()).trim();
  await link.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/node/`));
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
  await expect(page.getByTestId('node-gauges')).toContainText('JVM heap');
  await expect(page.getByRole('meter', { name: 'JVM heap' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Thread pools' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Garbage collection' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Circuit breakers' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Node information' })).toBeVisible();
  await expect(page.getByText('Operating system')).toBeVisible();
  // The Nodes tab stays highlighted for the detail route.
  await expect(page.getByRole('link', { name: 'Nodes', exact: true })).toHaveAttribute('aria-current', 'page');
  await page.screenshot({ path: `${SHOT}/node-detail-light.png`, fullPage: true });
  await setDark(page, true);
  await page.screenshot({ path: `${SHOT}/node-detail-dark.png`, fullPage: true });
  await setDark(page, false);

  // Info failed (403) but stats work.
  await page.route(/\/nodes\/[^/?]+$/, async (route) => {
    const res = await route.fetch({ headers: { ...route.request().headers(), 'accept-encoding': 'identity' } });
    const body = await res.json();
    body.info = { error: { kind: 'forbidden', message: 'no', es: { status: 403, type: 'security_exception', reason: 'r', privilege: 'monitor' } } };
    await route.fulfill({ response: res, json: body });
  });
  await page.reload();
  await expect(page.getByTestId('node-gauges')).toBeVisible();
  await expect(page.getByLabel('Node information', { exact: false }).getByRole('alert')).toContainText('monitor');
  await page.screenshot({ path: `${SHOT}/node-detail-403.png`, fullPage: true });

  await page.getByRole('link', { name: /All nodes/ }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/nodes$`));
});

test('dark mode screenshots of the new screens', async ({ page }) => {
  await login(page);
  await setDark(page, true);
  await openFirstIndex(page);
  await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
  await page.screenshot({ path: `${SHOT}/index-settings-dark.png` });
  await page.getByRole('tab', { name: 'Mappings' }).click();
  await expect(page.getByRole('list', { name: 'Mapping fields' })).toContainText('@timestamp');
  await page.screenshot({ path: `${SHOT}/index-mappings-dark.png` });
  await page.getByRole('tab', { name: 'Stats' }).click();
  await expect(page.getByRole('heading', { name: 'Indexing' })).toBeVisible();
  await page.screenshot({ path: `${SHOT}/index-stats-dark.png` });
  await page.goto(`./#/c/${CLUSTER}/cat`);
  await expect(page.locator('.body [role="row"]').first()).toBeVisible();
  await page.screenshot({ path: `${SHOT}/cat-dark.png` });
  await page.goto(`./#/c/${CLUSTER}/settings`);
  await expect(page.getByRole('heading', { name: 'Cluster settings' })).toBeVisible();
  await page.screenshot({ path: `${SHOT}/cluster-settings-dark.png` });
});
