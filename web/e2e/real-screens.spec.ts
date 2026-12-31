import { expect, test, type Page } from '@playwright/test';
import { goToTab, loadedRows } from './helpers';

/**
 * Every screen against a REAL Elasticsearch stack: the native dev stack (X-Pack security) or one of
 * the ReadonlyREST stacks (`scripts/stack.sh`). Run through `scripts/e2e.sh --real` (which starts
 * ap-server with `--auth none` and the cluster as `auth = "basic"`; a stack without the `_security`
 * API uses `auth_check = "root"`).
 *
 *   APERIO_E2E_URL           that server
 *   APERIO_E2E_REAL_CLUSTER  the cluster id in its config (es8 or es9)
 *   APERIO_E2E_REAL_STACK    `native` (X-Pack security) or `ror` (ReadonlyREST)
 *   APERIO_E2E_ES            the cluster's own URL, for the set-up and the clean-up (https, self-signed)
 *   APERIO_E2E_REAL_USER / APERIO_E2E_REAL_PASS    the account with every right (elastic / changeme)
 *   APERIO_E2E_REAL_READER   `user:password` of an account that may only read (ReadonlyREST stacks), or empty
 *   APERIO_E2E_REAL_LIMITED  `user:password` of an account that sees few indices and no cluster data
 *   APERIO_E2E_REAL_DATAADMIN  `label=user:password` list of data admins (partial rights on the prefixes apda-a- and apda-b-):
 *                        native `A=apda_a:...,B=apda_b:...` (no cluster privilege; cluster monitor), ReadonlyREST `dataadmin=dataadmin:secret`;
 *                        scripts/e2e.sh --real creates the native ones before the run (roles, users) and this spec removes them again
 *
 * First pass: the account with every right visits every screen and changes things through them
 * (a temp index, aliases, templates, a policy, a repository and a snapshot, all named `apreal-...`,
 * removed again at the end, also through Elasticsearch itself when a step failed). Second pass: the
 * restricted accounts visit every screen; a refusal must be shown as a clear message and must not
 * break the screen. Screens that degrade on a stack show their note, which is asserted.
 */
const CLUSTER = process.env['APERIO_E2E_REAL_CLUSTER'] ?? '';
const ES = process.env['APERIO_E2E_ES'] ?? '';
const STACK = process.env['APERIO_E2E_REAL_STACK'] ?? 'native';
const USER = process.env['APERIO_E2E_REAL_USER'] ?? 'elastic';
const PASS = process.env['APERIO_E2E_REAL_PASS'] ?? 'changeme';
const READER = process.env['APERIO_E2E_REAL_READER'] ?? '';
const LIMITED = process.env['APERIO_E2E_REAL_LIMITED'] ?? '';
const DATAADMINS: Record<string, [string, string]> = Object.fromEntries(
  (process.env['APERIO_E2E_REAL_DATAADMIN'] ?? '')
    .split(',')
    .filter((x) => x.includes('=') && x.includes(':'))
    .map((x) => {
      const [label, cred] = x.split('=') as [string, string];
      const [u, ...rest] = cred.split(':');
      return [label, [u ?? '', rest.join(':')] as [string, string]];
    }),
);
const DA_PASSWORD = 'apda-ui-pw-1';
const DA_INDICES = ['apda-a-ui', 'apda-b-ui', 'apda-secret-ui'];
const ROR = STACK === 'ror';
const P = 'apreal-';
const REPO_DIR = '/usr/share/elasticsearch/backups';

test.skip(!process.env['APERIO_E2E_URL'] || !CLUSTER || !ES, 'run through scripts/e2e.sh --real (needs APERIO_E2E_URL, APERIO_E2E_REAL_CLUSTER, APERIO_E2E_ES)');

// ---------------------------------------------------------------- Elasticsearch itself (set-up and clean-up)

async function es(method: string, path: string, body?: unknown): Promise<{ status: number; json: unknown }> {
  const res = await fetch(`${ES}${path}`, {
    method,
    headers: {
      authorization: `Basic ${Buffer.from(`${USER}:${PASS}`).toString('base64')}`,
      'content-type': 'application/json',
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  let json: unknown = null;
  try {
    json = JSON.parse(text);
  } catch {
    json = text;
  }
  return { status: res.status, json };
}

async function cleanup(): Promise<void> {
  // Concrete names only: wildcards in destructive requests are refused by default.
  const idx = await es('GET', `/_cat/indices/${P}*,restored-${P}*?format=json&h=index&expand_wildcards=all`);
  for (const r of (Array.isArray(idx.json) ? idx.json : []) as { index: string }[]) await es('DELETE', `/${r.index}`);
  const snaps = await es('GET', '/_snapshot');
  for (const repo of Object.keys((snaps.json ?? {}) as object).filter((n) => n.startsWith(P))) {
    await es('DELETE', `/_snapshot/${repo}/${P}snap`);
    await es('DELETE', `/_snapshot/${repo}`);
  }
  await es('DELETE', '/aplimited-real');
  for (const t of ['tpl', 'tpl2']) await es('DELETE', `/_index_template/${P}${t}`);
  await es('DELETE', `/_component_template/${P}comp`);
  await es('DELETE', `/_ilm/policy/${P}pol`);
  await es('DELETE', `/_ilm/policy/${P}pol2`);
  for (const n of DA_INDICES) await es('DELETE', `/${n}`);
  if (!ROR) {
    for (const n of ['apda_a', 'apda_b']) {
      await es('DELETE', `/_security/user/${n}`);
      await es('DELETE', `/_security/role/${n}`);
    }
  }
}

/** The data admins of the second pass: native roles and users, or (ReadonlyREST) only the indices. */
async function createDataAdmins(): Promise<void> {
  if (!ROR) {
    const privileges = ['read', 'view_index_metadata', 'monitor', 'manage', 'create_index', 'delete_index', 'write'];
    for (const [name, cluster] of [['apda_a', []], ['apda_b', ['monitor']]] as const) {
      await es('PUT', `/_security/role/${name}`, { cluster, indices: [{ names: ['apda-a-*', 'apda-b-*'], privileges }] });
      await es('PUT', `/_security/user/${name}`, { password: DA_PASSWORD, roles: [name] });
    }
  }
  for (const n of DA_INDICES) {
    await es('PUT', `/${n}`, { settings: { number_of_shards: 1, number_of_replicas: 0 } });
    await es('POST', `/${n}/_doc?refresh=true`, { x: 1 });
  }
}

test.beforeAll(async () => {
  await cleanup();
  for (const n of ['a', 'b']) {
    await es('PUT', `/${P}${n}`, { settings: { number_of_shards: 1, number_of_replicas: 0 } });
    await es('POST', `/${P}${n}/_doc?refresh=true`, { title: `Hello ${n}`, when: '2026-11-06T10:00:00Z' });
  }
  // The only index the `limited` account sees on a ReadonlyREST stack (pattern aplimited-*).
  await es('PUT', '/aplimited-real', { settings: { number_of_shards: 1, number_of_replicas: 0 } });
  await createDataAdmins();
  await es('PUT', `/_component_template/${P}comp`, {
    template: { mappings: { properties: { host: { type: 'keyword' } } } },
  });
  await es('PUT', `/_index_template/${P}tpl`, {
    index_patterns: [`${P}tpl-*`],
    priority: 4200,
    composed_of: [`${P}comp`],
    template: { settings: { number_of_shards: 1 } },
  });
});

test.afterAll(async () => {
  await cleanup();
});

// ---------------------------------------------------------------- helpers

interface Watched {
  pageErrors: string[];
  serverErrors: string[];
}

/** Collects uncaught page errors and 5xx answers of the application: neither may ever happen. */
function watch(page: Page): Watched {
  const w: Watched = { pageErrors: [], serverErrors: [] };
  page.on('pageerror', (e) => w.pageErrors.push(String(e)));
  page.on('response', (r) => {
    if (r.url().includes('/api/') && r.status() >= 500) w.serverErrors.push(`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`);
  });
  return w;
}

function expectHealthy(w: Watched): void {
  expect(w.pageErrors, 'uncaught page errors').toEqual([]);
  expect(w.serverErrors, 'answers of the application with status 5xx').toEqual([]);
}

async function signIn(page: Page, user: string, pass: string): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const form = page.getByTestId('cluster-signin');
  await expect(form).toBeVisible();
  await form.getByLabel('Cluster username', { exact: true }).fill(user);
  await form.getByLabel('Cluster password', { exact: true }).fill(pass);
  await form.getByRole('button', { name: 'Sign in to cluster', exact: true }).click();
  await expect(form).toHaveCount(0);
  await expect(page.getByTestId('nav')).toBeVisible();
}

async function openAdmin(page: Page): Promise<Watched> {
  const w = watch(page);
  await signIn(page, USER, PASS);
  return w;
}

const alerts = (page: Page) => page.locator('.error[role="alert"]');

/** Nothing on the screen reports an error, and the page does not scroll sideways. */
async function expectClean(page: Page): Promise<void> {
  await expect(alerts(page)).toHaveCount(0);
  await expectNoHorizontalScroll(page);
}

async function expectNoHorizontalScroll(page: Page): Promise<void> {
  const [scroll, client] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
  expect(scroll).toBeLessThanOrEqual(client);
}

async function go(page: Page, tab: string): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/${tab}`);
  await expect(page.getByTestId('nav')).toBeVisible();
}

const dialog = (page: Page) => page.getByTestId('confirm-dialog');
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });
const rowOf = (page: Page, name: string) => rows(page).filter({ hasText: name });
const api = (path: string) => `api/c/${CLUSTER}/${path}`;

async function setEditor(page: Page, testid: string, text: string): Promise<void> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  await editor.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

async function pickIndex(page: Page, testid: string, name: string): Promise<void> {
  const input = page.getByTestId(`${testid}-input`);
  await input.fill(name);
  const option = page.getByTestId(`${testid}-option`).filter({ hasText: new RegExp(`^\\s*${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*$`) });
  await expect(option).toBeVisible();
  await option.click();
  await expect(input).toHaveValue(name);
}

async function indexExists(name: string): Promise<boolean> {
  return (await es('HEAD', `/${name}`)).status === 200;
}

// ---------------------------------------------------------------- first pass: the account with every right

test.describe('every screen as an account with every right', () => {
  test('Overview: the summary strip and the shard grid', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'grid');
    await expect(page.getByTestId('overview')).toBeVisible();
    const strip = page.getByTestId('summary-strip');
    await expect(strip).toContainText(/\d[\d,]*\s+Indices/);
    await expect(strip).toContainText(/\d[\d,]*\s+Nodes/);
    await expect(strip).toContainText(/\d[\d,]*\s+Shards/);
    await expect(page.locator('.topbar .ver')).toHaveText(/ES \d+\./);
    await expectClean(page);
    expectHealthy(w);
  });

  test('Indices: filter, the temp indices, the detail', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'indices');
    await page.getByPlaceholder(/Filter by name/).fill(P);
    await expect(page.locator('.count')).toHaveText(/^2( of [\d,]+)? indices/);
    await expect(loadedRows(page)).toHaveCount(2);
    await expect(page.locator('.body')).toContainText(`${P}a`);
    await expectClean(page);
    await page.goto(`./#/c/${CLUSTER}/index/${P}a`);
    await expect(page.getByRole('heading', { name: `${P}a` }).first()).toBeVisible();
    await expect(page.locator('body')).toContainText('number_of_shards');
    await expectClean(page);
    expectHealthy(w);
  });

  test('Nodes', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'nodes');
    await expect(loadedRows(page).first()).toBeVisible();
    expect(await loadedRows(page).count()).toBeGreaterThanOrEqual(1);
    await expectClean(page);
    expectHealthy(w);
  });

  test('Nodes: tiers and a voting-only master on a multi-node cluster', async ({ page }) => {
    // Decided by what the cluster reports: a voting-only master (roles `mv`) and dedicated tiers.
    const cat = (await es('GET', '/_cat/nodes?format=json&h=name,node.role')).json as { name: string; 'node.role': string }[];
    const nodes = Array.isArray(cat) ? cat.map((n) => ({ name: n.name, roles: n['node.role'] })) : [];
    const voting = nodes.filter((n) => n.roles.includes('m') && n.roles.includes('v'));
    const tier = (letter: string) => nodes.filter((n) => n.roles.includes(letter)).length;
    test.skip(voting.length === 0 || tier('w') === 0 || tier('c') === 0, 'no voting-only master and warm and cold tiers in this cluster');
    const w = await openAdmin(page);
    await go(page, 'nodes');
    await expect(loadedRows(page).first()).toBeVisible();
    const row = (name: string) => page.locator('.body [role="row"]', { hasText: name }).first();
    for (const v of voting) await expect(row(v.name).locator('.roles')).toHaveText(/^\s*mv\s*$/);
    // The role buttons: master matches every master-eligible node (the voting-only one too).
    const roleBtn = (r: string) => page.locator(`[data-testid="role-filter"] [data-role="${r}"]`);
    await roleBtn('master').click();
    await expect(page.locator('.count')).toContainText(new RegExp(`^${nodes.filter((n) => n.roles.includes('m')).length}( of \\d+)? nodes`));
    await roleBtn('master').click();
    for (const [btn, letter] of [['warm', 'w'], ['cold', 'c']] as const) {
      await roleBtn(btn).click();
      await expect(page.locator('.count')).toContainText(new RegExp(`^${tier(letter)}( of \\d+)? nodes`));
      await roleBtn(btn).click();
    }
    // The zone attribute: a Zone column and buttons for the values the cluster reports, and a
    // zone selection that keeps exactly the nodes of that zone.
    const attrs = (await es('GET', '/_cat/nodeattrs?format=json&h=node,attr,value')).json as { node: string; attr: string; value: string }[];
    const zoneOf = new Map((Array.isArray(attrs) ? attrs : []).filter((a) => a.attr === 'zone').map((a) => [a.node, a.value]));
    const zoneNames = [...new Set(zoneOf.values())].sort();
    if (zoneNames.length > 0) {
      await expect(page.getByRole('columnheader', { name: 'Zone' })).toBeVisible();
      const zoneBtn = (z: string) => page.locator(`[data-testid="zone-filter"] [data-zone="${z}"]`);
      for (const z of zoneNames) await expect(zoneBtn(z)).toBeVisible();
      const first = zoneNames[0];
      await zoneBtn(first).click();
      const inZone = [...zoneOf.values()].filter((v) => v === first).length;
      await expect(page.locator('.count')).toContainText(new RegExp(`^${inZone}( of \\d+)? nodes`));
      await expect(loadedRows(page).first()).toBeVisible();
      const shown = await page.locator('.body [role="row"] [data-testid="node-zone"]').allInnerTexts();
      expect(shown.length).toBe(inZone);
      expect(shown.every((z) => z === first)).toBe(true);
      await zoneBtn(first).click();
    }
    await expectClean(page);
    expectHealthy(w);
  });

  test('Relocating: Active and Planned', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'relocating');
    await expect(page.getByTestId('reloc-moving')).toHaveText(/^\d/);
    await expect(page.getByTestId('sub-active')).toHaveAttribute('aria-current', 'page');
    await page.getByTestId('sub-planned').click();
    await expect(page.getByTestId('sub-planned')).toHaveAttribute('aria-current', 'page');
    await expect(page.getByTestId('planned-count')).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Cat: several APIs, recovery included', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'cat');
    const select = page.getByTestId('cat-api');
    await expect(select).toBeEnabled();
    const available = await select.locator('option').allInnerTexts();
    const wanted = ['indices', 'shards', 'nodes', 'allocation', 'health', 'recovery'].filter((a) => available.includes(a));
    expect(wanted).toContain('recovery');
    expect(wanted.length).toBeGreaterThanOrEqual(5);
    for (const a of wanted) {
      await select.selectOption(a);
      if (a === 'recovery') await page.getByTestId('cat-active-only').uncheck();
      await expect(page.getByTestId('cat-count')).toHaveText(/\d+ rows/);
      await expect(alerts(page)).toHaveCount(0);
    }
    await expectClean(page);
    expectHealthy(w);
  });

  test('Settings: the catalog of cluster settings', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'settings');
    await expect(page.getByTestId('cs-count')).toBeVisible();
    await expect(page.getByTestId('cs-search')).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Events: the stream follows a change made through Elasticsearch', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'events');
    await expect(page.getByTestId('events-count')).toBeVisible();
    await expect(page.getByTestId('stream-state')).toHaveAttribute('data-state', 'live');
    await es('PUT', `/${P}event`, { settings: { number_of_replicas: 0 } });
    await expect(page.getByRole('listitem').filter({ hasText: `Index ${P}event was added` })).toBeVisible({ timeout: 30_000 });
    await es('DELETE', `/${P}event`);
    await expect(page.getByRole('listitem').filter({ hasText: `Index ${P}event was deleted` })).toBeVisible({ timeout: 30_000 });
    await expectClean(page);
    expectHealthy(w);
  });

  test('REST console: a GET, then a PUT and a DELETE of a temp index with the confirmation', async ({ page }) => {
    const w = await openAdmin(page);
    await goToTab(page, 'REST console');
    await expect(page.getByTestId('console')).toBeVisible();
    await page.getByTestId('console-send').click();
    await expect(page.getByTestId('console-status')).toHaveText('200 OK');
    await expect(page.getByTestId('console-response').locator('.cm-content')).toContainText('"cluster_name"');
    // PUT goes straight out.
    await page.getByTestId('console-method').selectOption('PUT');
    await page.getByTestId('console-path').fill(`/${P}console`);
    await page.getByTestId('console-send').click();
    await expect(page.getByTestId('console-sent')).toHaveText(`PUT /${P}console`);
    await expect(page.getByTestId('console-status')).toHaveText('200 OK');
    expect(await indexExists(`${P}console`)).toBe(true);
    // DELETE asks first: Cancel changes nothing, confirming deletes.
    await page.getByTestId('console-method').selectOption('DELETE');
    await page.getByTestId('console-send').click();
    await expect(dialog(page)).toBeVisible();
    await expect(page.getByTestId('console-confirm-path')).toHaveText(`/${P}console`);
    await page.getByTestId('confirm-cancel').click();
    await expect(dialog(page)).toHaveCount(0);
    expect(await indexExists(`${P}console`)).toBe(true);
    await page.getByTestId('console-send').click();
    await page.getByTestId('confirm-ok').click();
    await expect(page.getByTestId('console-sent')).toHaveText(`DELETE /${P}console`);
    await expect(page.getByTestId('console-status')).toHaveText('200 OK');
    expect(await indexExists(`${P}console`)).toBe(false);
    await expectClean(page);
    expectHealthy(w);
  });

  test('Aliases: add, swap (move) and remove on temp indices', async ({ page }) => {
    const w = await openAdmin(page);
    await goToTab(page, 'Aliases');
    await expect(page.getByTestId('alias-view')).toBeVisible();
    // Add.
    await page.getByTestId('alias-add').click();
    await page.getByTestId('alias-form-alias').fill(`${P}al`);
    await pickIndex(page, 'alias-form-index', `${P}a`);
    await page.getByTestId('confirm-ok').click();
    await expect(page.getByTestId('alias-review-step')).toHaveText(`Add alias ${P}al to index ${P}a`);
    await page.getByTestId('confirm-ok').click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(page.getByTestId('alias-notice')).toHaveText(/Elasticsearch acknowledged the request/);
    await page.getByTestId('alias-search').fill(`${P}al`);
    await expect(rows(page)).toHaveCount(1);
    await expect(rows(page).first()).toContainText(`${P}a`);
    // Swap: the guided move to the other index is one atomic request.
    await page.getByTestId('alias-move').click();
    await pickIndex(page, 'alias-move-alias', `${P}al`);
    await page.getByTestId('alias-move-from').selectOption(`${P}a`);
    await pickIndex(page, 'alias-move-to', `${P}b`);
    await page.mouse.move(0, 0);
    await page.getByTestId('confirm-ok').click();
    await expect(page.getByTestId('alias-review-step')).toHaveCount(2);
    await page.getByTestId('confirm-ok').click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(rows(page)).toHaveCount(1);
    await expect(rows(page).first()).toContainText(`${P}b`);
    // The API needs the tab id the application names itself with (the per-tab cookie is bound to it).
    const tab = (await page.evaluate(() => sessionStorage.getItem('ap.tab.id'))) ?? '';
    const moved = (await (await page.request.get(api(`aliases?limit=50&q=${P}al`), { headers: { 'X-Aperio-Tab': tab } })).json()).rows as { alias: string; index: string }[];
    expect(moved.map((r) => r.index)).toEqual([`${P}b`]);
    // Remove.
    await rows(page).first().getByTestId('alias-remove').click();
    await expect(page.getByTestId('alias-review-step')).toHaveText(`Remove alias ${P}al from index ${P}b`);
    await page.getByTestId('confirm-ok').click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(page.getByText('No alias matches the filter.')).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Templates: the three lists, search and the simulation', async ({ page }) => {
    const w = await openAdmin(page);
    await goToTab(page, 'Templates');
    await expect(page.getByTestId('tpl-view-root')).toBeVisible();
    await page.getByTestId('tpl-search').fill(`${P}tpl`);
    await expect(rowOf(page, `${P}tpl`)).toHaveCount(1);
    await expect(rowOf(page, `${P}tpl`)).toContainText('4200');
    await page.getByTestId('tpl-tab-component').click();
    await page.getByTestId('tpl-search').fill(`${P}comp`);
    await expect(rowOf(page, `${P}comp`)).toContainText(`${P}tpl`);
    await page.getByTestId('tpl-tab-legacy').click();
    await expect(page.getByTestId('tpl-legacy-note')).toBeVisible();
    await expect(page.getByTestId('tpl-count')).toHaveText(/templates?$/);
    await page.getByTestId('tpl-tab-composable').click();
    await page.getByTestId('tpl-search').fill(`${P}tpl`);
    await rowOf(page, `${P}tpl`).getByTestId('tpl-edit').click();
    await page.getByTestId('tpl-sim-name').fill(`${P}tpl-2026`);
    await page.getByTestId('tpl-sim-name-run').click();
    await expect(page.getByTestId('tpl-sim-winner')).toContainText(`${P}tpl`);
    await page.getByTestId('tpl-sim-body-run').click();
    await expect(page.getByTestId('tpl-sim-body-result').getByTestId('tpl-sim-mappings')).toContainText('host');
    await expectClean(page);
    expectHealthy(w);
  });

  test('Analysis: an analyzer over a text', async ({ page }) => {
    const w = await openAdmin(page);
    await goToTab(page, 'Analysis');
    await expect(page.getByTestId('analysis')).toBeVisible();
    await page.getByTestId('analysis-example-standard').click();
    await page.getByTestId('analysis-run').click();
    await expect(page.getByTestId('analysis-count')).toHaveText(/\d+ tokens/);
    await expect(page.getByTestId('analysis-row').first()).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Create index: create a temp index, then delete it from the Indices screen', async ({ page }) => {
    const w = await openAdmin(page);
    await goToTab(page, 'Create index');
    await expect(page.getByTestId('create-view')).toBeVisible();
    const name = `${P}created`;
    await page.getByTestId('create-name').fill(name);
    await page.getByTestId('create-shards').fill('1');
    await page.getByTestId('create-replicas').fill('0');
    await page.getByTestId('create-review-open').click();
    await expect(page.getByTestId('create-review-request')).toHaveText(`PUT /${name}`);
    await page.getByTestId('create-review-send').click();
    await expect(page.getByTestId('create-done')).toContainText(`Index ${name} was created`);
    expect(await indexExists(name)).toBe(true);
    // Delete it through the Indices screen: select, Delete, type the word.
    await go(page, 'indices');
    await page.getByPlaceholder(/Filter by name/).fill(name);
    await expect(loadedRows(page)).toHaveCount(1);
    await loadedRows(page).first().locator('input[type=checkbox]').click();
    await expect(page.getByTestId('selection-bar')).toContainText('1 selected');
    await page.getByTestId('ops-bar').getByRole('button', { name: 'Delete' }).click();
    await dialog(page).getByTestId('confirm-phrase').fill('delete');
    await dialog(page).getByTestId('confirm-ok').click();
    await expect(page.getByTestId('op-summary')).toContainText('Deleted 1 of 1 index.');
    expect(await indexExists(name)).toBe(false);
    expectHealthy(w);
  });

  test('ILM: status, policies, create and delete a temp policy', async ({ page }) => {
    const w = await openAdmin(page);
    await goToTab(page, 'ILM');
    await expect(page.getByTestId('ilm-view')).toBeVisible();
    await expect(page.getByTestId('ilm-mode')).toHaveAttribute('data-mode', /^(RUNNING|STOPPING|STOPPED)$/);
    await expect(page.getByTestId('ilm-policy-count')).toHaveText(/\d+ (of \d+ )?policies/);
    await page.getByTestId('ilm-policy-new').click();
    await page.getByTestId('ilm-policy-name').fill(`${P}pol`);
    await page.getByTestId('ilm-starter-rollover-only').click();
    await page.getByTestId('confirm-ok').click();
    await expect(page.getByTestId('ilm-review-request')).toContainText(`PUT /_ilm/policy/${P}pol`);
    await page.getByTestId('confirm-ok').click();
    await expect(dialog(page)).toHaveCount(0);
    await page.getByTestId('ilm-policy-search').fill(`${P}pol`);
    await expect(rowOf(page, `${P}pol`)).toHaveCount(1);
    await rowOf(page, `${P}pol`).getByTestId('ilm-policy-delete').click();
    await expect(page.getByTestId('ilm-review-request')).toHaveText(`DELETE /_ilm/policy/${P}pol`);
    await page.getByTestId('confirm-ok').click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(rowOf(page, `${P}pol`)).toHaveCount(0);
    await page.getByTestId('ilm-sub-indices').click();
    await expect(page.getByTestId('ilm-index-count')).toHaveText(/\d+ (of \d+ )?(indices|index)/);
    await expectClean(page);
    expectHealthy(w);
  });

  test('Snapshots: repository, snapshot, restore with rename, delete the snapshot and the repository', async ({ page }) => {
    const w = await openAdmin(page);
    await goToTab(page, 'Snapshots');
    await expect(page.getByTestId('snapshots-view')).toBeVisible();
    const repo = `${P}repo`;
    // Repository of type fs below path.repo.
    await page.getByTestId('sub-repos').click();
    await page.getByTestId('repo-create').click();
    await page.getByTestId('repo-name').fill(repo);
    await page.getByTestId('repo-fs-location').fill(`${REPO_DIR}/${repo}`);
    await dialog(page).getByRole('button', { name: 'Review request' }).click();
    await dialog(page).getByRole('button', { name: 'Create repository' }).click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(page.getByTestId('repo-notice')).toContainText(`Repository ${repo} was saved.`);
    const row = page.getByTestId('repo-row').filter({ has: page.getByText(repo, { exact: true }) });
    await row.getByTestId('repo-verify').click();
    await expect(page.getByTestId('repo-notice')).toContainText(`${repo} verified by`);
    // A snapshot of a temp index.
    await page.getByTestId('sub-list').click();
    await expect(page.getByTestId('snap-panel')).toBeVisible();
    await page.getByTestId('snap-repo').selectOption(repo);
    await page.getByTestId('snap-create').click();
    await page.getByTestId('snap-create-name').fill(`${P}snap`);
    await page.getByTestId('snap-create-indices').fill(`${P}a`);
    // Without the cluster state: on X-Pack security it would add the system index .security-7.
    await page.getByTestId('snap-create-global').uncheck();
    await dialog(page).getByRole('button', { name: 'Review request' }).click();
    await dialog(page).getByRole('button', { name: 'Create snapshot', exact: true }).click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(page.getByTestId('snap-notice')).toContainText(`Snapshot ${P}snap was started.`);
    await expect
      .poll(async () => ((await es('GET', `/_snapshot/${repo}/${P}snap`)).json as { snapshots?: { state: string }[] }).snapshots?.[0]?.state, { timeout: 60_000 })
      .toBe('SUCCESS');
    await page.reload();
    await expect(page.getByTestId('snapshots-view')).toBeVisible();
    await page.getByTestId('sub-list').click();
    await page.getByTestId('snap-repo').selectOption(repo);
    await expect(rowOf(page, `${P}snap`)).toHaveCount(1);
    await expect(rowOf(page, `${P}snap`)).toContainText('SUCCESS');
    // Restore with a rename: the original stays, a copy appears.
    await rowOf(page, `${P}snap`).getByTestId('snap-restore').click();
    await expect(page.getByTestId('restore-summary')).toBeVisible();
    await page.getByTestId('restore-rename-pattern').fill(`${P}(.+)`);
    await page.getByTestId('restore-rename-replacement').fill(`restored-${P}$1`);
    await expect(page.getByTestId('restore-row').filter({ hasText: `restored-${P}a` })).toHaveCount(1);
    await dialog(page).getByRole('button', { name: 'Review request' }).click();
    await dialog(page).getByRole('button', { name: 'Restore', exact: true }).click();
    await expect(dialog(page)).toHaveCount(0);
    await expect.poll(() => indexExists(`restored-${P}a`), { timeout: 60_000 }).toBe(true);
    // A snapshot cannot be deleted while a restore from it is running: wait until none is.
    await expect
      .poll(async () => ((await es('GET', `/_cat/recovery?active_only=true&format=json&h=index`)).json as { index: string }[]).filter((r) => r.index === `restored-${P}a`).length, { timeout: 60_000 })
      .toBe(0);
    // Recoveries can be done while the cluster state still lists the restore (ES 9 answers a delete in
    // that moment with 503 concurrent_snapshot_execution_exception): wait for the state as well.
    await expect
      .poll(async () => Object.keys(((await es('GET', '/_cluster/state/restore?filter_path=restore.snapshots')).json as { restore?: { snapshots?: object } }).restore?.snapshots ?? {}).length, { timeout: 60_000 })
      .toBe(0);
    // Delete the snapshot (the list's checkbox), then the repository.
    await rowOf(page, `${P}snap`).getByRole('checkbox').check();
    await page.getByTestId('snap-delete-selected').click();
    await dialog(page).getByRole('button', { name: 'Delete snapshot', exact: true }).click();
    // The dialog closes when Elasticsearch accepts the deletion; a refusal stays in it as an alert (shown in the failure).
    await expect
      .poll(async () => ((await dialog(page).count()) === 0 ? 'closed' : `open: ${(await dialog(page).getByRole('alert').allInnerTexts()).join(' | ')}`), { timeout: 30_000 })
      .toBe('closed');
    await expect(rowOf(page, `${P}snap`)).toHaveCount(0);
    await page.getByTestId('sub-repos').click();
    await row.getByTestId('repo-delete').click();
    await dialog(page).getByRole('button', { name: 'Delete repository' }).click();
    await expect(page.getByTestId('repo-row').filter({ has: page.getByText(repo, { exact: true }) })).toHaveCount(0);
    // The repository leaves the cluster state of every node a moment after the answer (10-node stacks).
    await expect.poll(async () => (await es('GET', `/_snapshot/${repo}`)).status, { timeout: 15_000 }).toBe(404);
    await expectClean(page);
    expectHealthy(w);
  });
});

// ---------------------------------------------------------------- first pass, continued: the monitoring and tuning screens

/** The nodes the cluster reports, by name. */
async function nodeNames(): Promise<string[]> {
  const cat = (await es('GET', '/_cat/nodes?format=json&h=name')).json as { name: string }[];
  return Array.isArray(cat) ? cat.map((n) => n.name) : [];
}

const refreshButton = (page: Page) => page.getByRole('button', { name: 'Refresh', exact: true });

/** Clicks Refresh until `ready()` holds: the server needs two samples and may keep a minimum gap between them. */
async function refreshUntil(page: Page, ready: () => Promise<boolean>): Promise<void> {
  await expect
    .poll(
      async () => {
        if (await ready()) return true;
        if (await refreshButton(page).isEnabled()) await refreshButton(page).click();
        await page.waitForTimeout(500);
        return await ready();
      },
      { timeout: 60_000, intervals: [300] },
    )
    .toBe(true);
}

test.describe('the Monitor and Tools screens as an account with every right', () => {
  test('Health check: every check reports a status', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'health');
    await expect(page.getByTestId('health-view')).toBeVisible();
    await expect(page.getByTestId('health-summary')).toBeVisible();
    await expect(page.locator('[data-testid^="health-check-"]')).toHaveCount(26);
    await expect(page.locator('[data-testid^="health-check-"] .badge').first()).toBeVisible();
    await expect(page.getByTestId('health-check-cluster_status')).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Performance: thread pools of every node, then the other sections', async ({ page }) => {
    const w = await openAdmin(page);
    const nodes = await nodeNames();
    expect(nodes.length).toBeGreaterThanOrEqual(1);
    await go(page, 'ops');
    await expect(page.getByTestId('ops-view')).toBeVisible();
    await expect(page.getByTestId('ops-findings')).toBeVisible();
    await expect(page.getByTestId('sub-pools')).toHaveAttribute('aria-current', 'page');
    await expect(page.getByTestId('pools-panel')).toBeVisible();
    // One row per node and pool: the write pool has exactly one row per node.
    await expect(page.getByTestId('pools-pool').locator('option[value="write"]')).toHaveCount(1);
    await expect(page.getByTestId('pools-cards')).toContainText('write');
    await page.getByTestId('pools-pool').selectOption('write');
    await page.getByTestId('pools-sub-nodes').click();
    await expect(page.getByTestId('pools-row')).toHaveCount(nodes.length);
    await expectClean(page);

    await page.getByTestId('sub-tasks').click();
    await expect(page.getByTestId('tasks-panel')).toBeVisible();
    await expect(page.getByTestId('tasks-total')).toBeVisible();
    await expectClean(page);

    await page.getByTestId('sub-queue').click();
    await expect(page.getByTestId('queue-panel')).toBeVisible();
    await expect(page.getByTestId('queue-stats')).toBeVisible();
    await expectClean(page);

    await page.getByTestId('sub-pressure').click();
    await expect(page.getByTestId('pressure-panel')).toBeVisible();
    await expect(page.getByTestId('pressure-row').first().or(page.getByTestId('pressure-empty'))).toBeVisible();
    await expectClean(page);

    await page.getByTestId('sub-threads').click();
    await expect(page.getByTestId('threads-panel')).toBeVisible();
    await page.getByTestId('threads-node').fill(nodes[0] ?? '');
    await page.getByTestId('threads-get').click();
    await expect(page.getByTestId('threads-text')).toContainText(/\S{10}/);
    await expectClean(page);

    await page.getByTestId('sub-rates').click();
    await expect(page.getByTestId('rates-panel')).toBeVisible();
    for (const id of ['indexing', 'search', 'get', 'delete']) await expect(page.getByTestId(`rates-card-${id}`)).toBeVisible();
    // The server samples only while a page is open: rates appear after the second sample.
    await refreshUntil(page, async () => (await page.getByTestId('rates-wait-note').count()) === 0 && (await page.getByTestId('rates-node-row').count()) > 0);
    await expect(page.getByTestId('rates-card-indexing')).toContainText(/\d/);
    await expect(page.getByTestId('rates-node-row')).toHaveCount(nodes.length);
    await expectClean(page);

    await page.getByTestId('sub-hotspots').click();
    await expect(page.getByTestId('hotspots-panel')).toBeVisible();
    await expect(page.getByTestId('hotnodes-row').first()).toBeVisible({ timeout: 30_000 });
    await page.getByTestId('hotspots-sub-shards').click();
    await expect(page.getByTestId('hotshards-table').or(page.getByTestId('hotshards-empty')).or(page.getByTestId('hotshards-wait'))).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Force merge advisor: indices and ILM policies', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'forcemerge');
    await expect(page.getByTestId('forcemerge-view')).toBeVisible();
    await expect(page.getByTestId('fm-indices')).toBeVisible();
    await page.getByTestId('fm-q').fill(P);
    await expect(page.getByTestId('fm-row').first()).toBeVisible({ timeout: 30_000 });
    await expect(page.getByTestId('fm-summary')).toBeVisible();
    await expectClean(page);
    await page.getByTestId('fm-sub-ilm').click();
    await expect(page.getByTestId('fm-ilm')).toBeVisible();
    await expect(page.getByTestId('fm-ilm-finding').first().or(page.getByTestId('fm-ilm-none'))).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Search analysis: the Inspector profiles a match_all, then the other sections', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'searchanalysis');
    await expect(page.getByTestId('searchanalysis-view')).toBeVisible();
    await expect(page.getByTestId('shapes-panel')).toBeVisible();
    await expectClean(page);

    await page.getByTestId('sa-sub-inspector').click();
    await expect(page.getByTestId('inspector-panel')).toBeVisible();
    await page.getByTestId('inspector-indices').fill(`${P}a`);
    await setEditor(page, 'inspector-editor', '{"query":{"match_all":{}}}');
    await page.getByTestId('inspector-run').click();
    await expect(page.getByTestId('inspector-summary')).toContainText(/Took .*; \d[\d,]* hits; \d+ shards?/);
    await expect(page.getByTestId('inspector-slow-shards')).toBeVisible();
    await expect(page.getByTestId('inspector-findings')).toBeVisible();
    await expect(page.getByTestId('inspector-problem')).toHaveCount(0);
    await expectClean(page);

    await page.getByTestId('sa-sub-indices').click();
    await expect(page.getByTestId('searchstats-panel')).toBeVisible();
    await page.getByTestId('searchstats-name').fill(`${P}a`);
    await expect(page.getByTestId('searchstats-row').first()).toBeVisible({ timeout: 30_000 });
    await expectClean(page);

    await page.getByTestId('sa-sub-slowlog').click();
    await expect(page.getByTestId('slowlog-panel')).toBeVisible();
    // No slow-log source is configured for this server: the screen explains how to set one up.
    await expect(page.getByTestId('slowlog-unavailable')).toBeVisible();
    await expectClean(page);
    expectHealthy(w);
  });

  test('Overview: the size and indexing rate color layers of the density map', async ({ page }) => {
    const w = await openAdmin(page);
    await go(page, 'grid');
    await page.getByTestId('view-density').click();
    const metric = page.getByTestId('grid-metric');
    await expect(metric).toBeVisible();
    await expect(metric.locator('option')).toHaveText(['State', 'Size', 'Indexing rate']);
    const legend = page.getByTestId('grid-metric-legend');
    await metric.selectOption('size');
    await expect(page.getByTestId('grid-metric-note')).toContainText('Stored data');
    await expectClean(page);
    await metric.selectOption('rate');
    await expect(page.getByTestId('grid-metric-note')).toBeVisible();
    // The rate layer needs two samples: until then the note says so and the state colors stay.
    await expect(legend).toBeVisible({ timeout: 60_000 });
    await expect(legend).toContainText('Indexing rate');
    await expect(page.getByTestId('grid-metric-note')).toContainText('Indexing rate (docs/s), averaged over');
    await metric.selectOption('state');
    await expect(legend).toHaveCount(0);
    await expectClean(page);
    expectHealthy(w);
  });

  test('Performance: a running reindex is found in Running tasks and cancelled through the confirmation dialog', async ({ page }) => {
    const src = `${P}rsrc`;
    const dst = `${P}rdst`;
    const opaque = `ape2e-cancel-${Date.now()}`;
    const auth = `Basic ${Buffer.from(`${USER}:${PASS}`).toString('base64')}`;
    const w = await openAdmin(page);
    try {
      await es('DELETE', `/${src}`);
      await es('DELETE', `/${dst}`);
      await es('PUT', `/${src}`, { settings: { number_of_shards: 1, number_of_replicas: 0 } });
      const bulk = Array.from({ length: 120 }, (_, i) => `{"index":{}}\n{"n":${i}}\n`).join('');
      const b = await fetch(`${ES}/${src}/_bulk?refresh=true`, { method: 'POST', headers: { authorization: auth, 'content-type': 'application/x-ndjson' }, body: bulk });
      expect(b.status).toBe(200);
      // One document per batch at one request per second: it keeps running for minutes.
      const start = await fetch(`${ES}/_reindex?wait_for_completion=false&requests_per_second=1`, {
        method: 'POST',
        headers: { authorization: auth, 'content-type': 'application/json', 'x-opaque-id': opaque },
        body: JSON.stringify({ source: { index: src, size: 1 }, dest: { index: dst } }),
      });
      expect(start.status).toBe(200);
      const taskId = ((await start.json()) as { task: string }).task;
      expect(taskId).toMatch(/^[^:]+:\d+$/);

      await go(page, 'ops/tasks');
      await expect(page.getByTestId('tasks-panel')).toBeVisible();
      await page.getByTestId('tasks-action').fill('reindex');
      const row = page.locator(`[data-testid="tasks-row"][data-id="${taskId}"]`);
      await refreshUntil(page, async () => (await row.count()) === 1);
      await expect(row).toContainText('indices:data/write/reindex');
      await row.getByTestId('task-cancel').click();
      await expect(dialog(page)).toBeVisible();
      await expect(page.getByTestId('cancel-facts')).toContainText(taskId);
      await expect(page.getByTestId('task-cancel-request-line')).toContainText(`/_tasks/${taskId}/_cancel`);
      await dialog(page).getByTestId('confirm-ok').click();
      await expect(dialog(page)).toHaveCount(0);
      await expect(page.getByTestId('tasks-problem')).toHaveCount(0);

      // Elasticsearch itself: the task ends cancelled (or its stored result is gone).
      await expect
        .poll(
          async () => {
            const t = await es('GET', `/_tasks/${taskId}`);
            if (t.status === 404) return 'gone';
            const body = t.json as { completed?: boolean; task?: { cancelled?: boolean; status?: { canceled?: string } }; response?: { canceled?: string } };
            if (!body.completed) return 'running';
            // A cancelled reindex stores its result with `canceled: "by user request"`.
            return body.response?.canceled || body.task?.status?.canceled || body.task?.cancelled === true ? 'cancelled' : 'finished';
          },
          { timeout: 60_000, intervals: [500] },
        )
        .toMatch(/^(cancelled|gone)$/);
      // ... and the screen no longer lists it.
      await refreshUntil(page, async () => (await row.count()) === 0);
      await expect(alerts(page)).toHaveCount(0);
      expectHealthy(w);
    } finally {
      await es('POST', `/_tasks/_cancel?actions=*reindex`);
      await es('DELETE', `/${dst}`);
      await es('DELETE', `/${src}`);
    }
  });
});

// ---------------------------------------------------------------- second pass: restricted accounts

const SCREENS = ['grid', 'indices', 'nodes', 'relocating', 'cat', 'settings', 'events', 'console', 'aliases', 'templates', 'analysis', 'create-index', 'ilm', 'snapshots'];
/** What a refusal may say on a screen: the ErrorView titles and the words of the messages. */
const REFUSAL = /Insufficient permissions|rejected your credentials|not allowed|privilege|forbidden|refus|denied|Request failed|unauthori[sz]ed/i;

const accounts: { label: string; cred: string; mutate: boolean }[] = [
  { label: 'a read-only account', cred: READER, mutate: true },
  { label: 'an account with a few indices and no cluster data', cred: LIMITED, mutate: false },
];

for (const acc of accounts) {
  test.describe(`every screen as ${acc.label}`, () => {
    test.skip(acc.cred === '', `no such account on the ${STACK} stack`);
    const [user, pass] = acc.cred.split(':') as [string, string];

    test(`${user}: each screen renders, and a refusal is a clear message that leaves the screen usable`, async ({ page }) => {
      const w = watch(page);
      await signIn(page, user, pass);
      const refused: string[] = [];
      for (const tab of SCREENS) {
        await go(page, tab);
        // Let the screen load and settle; a screen is either showing data or a message, never blank.
        await page.waitForTimeout(1500);
        await expect(page.getByTestId('nav'), `${tab}: the navigation stays`).toBeVisible();
        await expectNoHorizontalScroll(page);
        const texts = await alerts(page).allInnerTexts();
        for (const t of texts) {
          expect(t, `${tab}: the message of a refusal is clear`).toMatch(REFUSAL);
          refused.push(`${tab}: ${t.replace(/\s+/g, ' ').trim().slice(0, 100)}`);
        }
        const main = await page.locator('main, .view, body').first().innerText();
        expect(main.trim().length, `${tab}: the screen is not blank`).toBeGreaterThan(20);
      }
      test.info().annotations.push({ type: 'refusals', description: refused.join(' | ') || 'none' });
      expectHealthy(w);
    });

    // Only the read-only account reaches the dialogs (the other one is refused before that).
    if (acc.mutate)
      test(`${user}: a change the account may not make is refused with a message in the dialog`, async ({ page }) => {
      const w = watch(page);
      await signIn(page, user, pass);
      await goToTab(page, 'Aliases');
      await expect(page.getByTestId('alias-view')).toBeVisible();
      await page.getByTestId('alias-add').click();
      await page.getByTestId('alias-form-alias').fill(`${P}denied`);
      await pickIndex(page, 'alias-form-index', `${P}a`);
      await page.getByTestId('confirm-ok').click();
      await page.getByTestId('confirm-ok').click();
      await expect(dialog(page).getByRole('alert')).toContainText(REFUSAL);
      await expect(dialog(page)).toBeVisible();
      await page.getByTestId('confirm-cancel').click();
      expect((await es('GET', `/_alias/${P}denied`)).status).toBe(404);
      // The console shows the status of the refusal as a result.
      await goToTab(page, 'REST console');
      await page.getByTestId('console-method').selectOption('PUT');
      await page.getByTestId('console-path').fill(`/${P}denied`);
      await page.getByTestId('console-send').click();
      await expect(page.getByTestId('console-status')).toHaveText(/^(401|403) /);
      expect(await indexExists(`${P}denied`)).toBe(false);
      expectHealthy(w);
    });
  });
}

// ---------------------------------------------------------------- third pass: data admins (partial rights)

/**
 * Data admins have rights on some index prefixes and few or no cluster privileges: the application
 * shows what they may see, greys out what they may not use, says what does not work and why, and never
 * signs them out (ARCHITECTURE 5.24 and 5.25). Native: A has no cluster privilege, B has `monitor`.
 * ReadonlyREST: `dataadmin` may call only `GET /` among the cluster actions.
 */
const hash = (page: Page, tab: string) => page.goto(`./#/c/${CLUSTER}/${tab}`);

async function stays(page: Page): Promise<void> {
  await expect(page).not.toHaveURL(/#\/login/);
  await expect(page.getByTestId('cluster-signin')).toHaveCount(0);
  await expect(page.getByTestId('nav')).toBeVisible();
}

async function disabledWithReason(page: Page, testid: string, pattern: RegExp): Promise<void> {
  const button = page.getByTestId(testid).first();
  await expect(button).toBeDisabled();
  const id = await button.getAttribute('aria-describedby');
  expect(id).toBeTruthy();
  await expect(page.locator(`[id="${id}"]`)).toHaveText(pattern);
}

/** Native A (no cluster privilege) cannot list indices; ReadonlyREST filters `_cat/indices` for dataadmin, which gets the list. */
const withoutIndexList = (label: string) => label === 'A';

for (const [label, [user, pass]] of Object.entries(DATAADMINS)) {
  test.describe(`a data admin (${label}: ${user})`, () => {
    test(`${user}: the lists say what is missing, an index opens by name, the app never signs out`, async ({ page }) => {
      const w = watch(page);
      await signIn(page, user, pass);
      await hash(page, 'indices');
      await stays(page);
      if (withoutIndexList(label)) {
        await expect(page.getByTestId('indices-unavailable')).toBeVisible();
        await expect(page.getByTestId('indices-unavailable')).toContainText('/_cat/indices');
        await page.getByTestId('open-index-name').fill('apda-a-ui');
        await page.getByTestId('open-index-form').getByRole('button', { name: 'Open' }).click();
        await expect(page).toHaveURL(/#\/c\/[^/]+\/index\/apda-a-ui/);
        await expect(page.locator('body')).toContainText('number_of_shards');
      } else {
        await expect(page.getByTestId('indices-scope-note')).toBeVisible();
        await page.getByPlaceholder(/Filter by name/).fill('apda-');
        await expect(loadedRows(page).first()).toBeVisible();
        const names = await loadedRows(page).locator('.mono').allInnerTexts();
        expect(names).toEqual(expect.arrayContaining(['apda-a-ui', 'apda-b-ui']));
        expect(names).not.toContain('apda-secret-ui');
        for (const n of names) expect(n).toMatch(/^apda-[ab]-/);
        await expect(page.getByTestId('strip-scope')).toBeVisible();
      }
      // the indicator and its panel
      await page.getByTestId('limits-indicator').click();
      const panel = page.getByTestId('limits-panel');
      await expect(panel).toBeVisible();
      if (withoutIndexList(label)) {
        await expect(panel.getByTestId('limits-sources')).toContainText('Elasticsearch said:');
        await expect(panel.getByTestId('limits-sources').locator('li')).toHaveCount(4);
      } else if (ROR) {
        // The index list works; the shard list, the node list and the health are refused.
        await expect(panel.getByTestId('limits-sources').locator('li')).toHaveCount(3);
        await expect(panel.getByTestId('limits-derived')).toContainText('worst health');
      } else {
        await expect(panel.getByTestId('limits-derived')).toContainText('only the indices your account can see');
      }
      await page.keyboard.press('Escape');
      // an index the account may not see
      await hash(page, 'index/apda-secret-ui');
      await expect(page.getByTestId('index-unreachable')).toContainText('not found, or your account has no permission');
      await stays(page);
      // every screen renders; a refusal is an explanation, never a sign-in form
      for (const tab of SCREENS) {
        await hash(page, tab);
        await page.waitForTimeout(1200);
        await stays(page);
        await expectNoHorizontalScroll(page);
      }
      expectHealthy(w);
    });

    test(`${user}: write controls are disabled with a reason (or learned after the first refusal on ReadonlyREST)`, async ({ page }) => {
      await signIn(page, user, pass);
      if (ROR) {
        // No _security API: nothing is known in advance; the first refused write teaches the app.
        await hash(page, 'snapshots');
        await page.getByTestId('sub-repos').click();
        await expect(page.getByTestId('repo-create')).toBeEnabled();
        await page.getByTestId('repo-create').click();
        await page.getByTestId('repo-name').fill(`${P}dadenied`);
        await page.getByTestId('repo-fs-location').fill(`${REPO_DIR}/${P}dadenied`);
        await dialog(page).getByRole('button', { name: 'Review request' }).click();
        await dialog(page).getByRole('button', { name: 'Create repository' }).click();
        await expect(dialog(page).getByRole('alert')).toContainText(REFUSAL);
        await page.getByTestId('confirm-cancel').click();
        await disabledWithReason(page, 'repo-create', /Elasticsearch refused it/);
        await stays(page);
        return;
      }
      await hash(page, 'templates');
      await disabledWithReason(page, 'tpl-create', /may not change templates/);
      await hash(page, 'ilm');
      await disabledWithReason(page, 'ilm-policy-new', /may not change ILM policies/);
      await hash(page, 'snapshots');
      await page.getByTestId('sub-repos').click();
      await disabledWithReason(page, 'repo-create', /may not change repositories/);
      if (label === 'B') {
        await hash(page, 'settings');
        await expect(page.getByRole('button', { name: 'Add setting' })).toBeDisabled();
        await hash(page, 'relocating');
        await expect(page.getByTestId('limits-edit')).toBeDisabled();
      }
      // Create index: allowed under the visible prefixes, greyed out outside them
      await hash(page, 'create-index');
      await page.getByTestId('create-name').fill('apda-secret-newindex');
      await disabledWithReason(page, 'create-review-open', /may not create an index/);
      await page.getByTestId('create-name').fill('apda-a-newindex');
      await expect(page.getByTestId('create-review-open')).toBeEnabled();
      // the console is never disabled
      await goToTab(page, 'REST console');
      await expect(page.getByTestId('console-send')).toBeEnabled();
    });

    test(`${user}: light and dark, 400 px`, async ({ page }) => {
      await signIn(page, user, pass);
      await hash(page, 'indices');
      await expect(page.getByTestId('limits-indicator')).toBeVisible();
      for (const scheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme: scheme });
        await page.getByTestId('limits-indicator').click();
        await expect(page.getByTestId('limits-panel')).toBeVisible();
        await page.keyboard.press('Escape');
      }
      await page.setViewportSize({ width: 400, height: 800 });
      await expectNoHorizontalScroll(page);
    });
  });
}
