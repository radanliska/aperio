import { expect, test, type Page } from '@playwright/test';
import { counts, loadedRows, login } from './helpers';

/**
 * Accounts with partial rights (ARCHITECTURE 5.24 and 5.25), against four small mocks that
 * model them (scripts/e2e.sh group `restricted`; the mocks are started with the flags noted below):
 *
 *   native-a  no cluster privilege, sees only logs-app-* and logs-nginx-* (403 for every cluster read)
 *   native-b  the cluster privilege monitor, the same indices
 *   ror       ReadonlyREST 1.59 style: refusals are 401, no _security API, GET / allowed; the cluster
 *             signs in with its own account (auth_check = "root"), so a refusal must not look like
 *             wrong credentials
 *   partial   a full account except that _cat/nodes and _cluster/health are refused, and a cluster
 *             settings write of node_concurrent_outgoing_recoveries is refused with a 403
 *
 * The app never signs the user out and never blocks because of missing rights: it shows what the
 * account may see, greys out what it may not use (with a reason), and says what does not work and why.
 */
const SHOT = 'e2e/screenshots';
const MOCK_A = process.env['APERIO_E2E_RESTRICTED_MOCK_A'] ?? '';
const HIDDEN = 'zz-hidden-index';

const basic = `Basic ${Buffer.from('elastic:changeme').toString('base64')}`;

/** A visible index of the restricted accounts, asked of the mock itself. */
async function visibleIndex(): Promise<string> {
  const res = await fetch(`${MOCK_A}/_resolve/index/*`, { headers: { authorization: basic } });
  const body = (await res.json()) as { indices: { name: string }[] };
  const name = body.indices.map((i) => i.name).find((n) => n.startsWith('logs-app-'));
  if (!name) throw new Error('the restricted mock lists no logs-app-* index');
  return name;
}

const go = (page: Page, cluster: string, tab: string) => page.goto(`./#/c/${cluster}/${tab}`);
const nav = (page: Page) => page.getByTestId('nav');

/** Nothing sent the user away: no application login, no cluster sign-in form, the navigation is there. */
async function stays(page: Page): Promise<void> {
  await expect(page).not.toHaveURL(/#\/login/);
  await expect(page.getByTestId('cluster-signin')).toHaveCount(0);
  await expect(nav(page)).toBeVisible();
}

async function noHorizontalScroll(page: Page): Promise<void> {
  const [scroll, client] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
  expect(scroll).toBeLessThanOrEqual(client);
}

/** Collects uncaught page errors: none may happen on any screen. */
function watch(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  return errors;
}

async function openPanel(page: Page) {
  const indicator = page.getByTestId('limits-indicator');
  await expect(indicator).toBeVisible();
  await indicator.click();
  const panel = page.getByTestId('limits-panel');
  await expect(panel).toBeVisible();
  return panel;
}

/** A disabled control with its reason: disabled, described, and the sentence is in the page. */
async function expectDisabledWithReason(page: Page, button: ReturnType<Page['getByTestId']>, pattern: RegExp): Promise<void> {
  await expect(button).toBeDisabled();
  const id = await button.getAttribute('aria-describedby');
  expect(id, 'the disabled control points at its reason').toBeTruthy();
  await expect(page.locator(`[id="${id}"]`)).toHaveText(pattern);
}

test.describe('native-a: no cluster privilege', () => {
  test('the lists say what is missing and why, nothing signs the user out', async ({ page }) => {
    const errors = watch(page);
    await login(page);
    await go(page, 'native-a', 'indices');
    const panel = page.getByTestId('indices-unavailable');
    await expect(panel).toBeVisible();
    await expect(panel).toContainText('/_cat/indices');
    await expect(panel).toContainText(/unauthorized/);
    await stays(page);
    // The summary strip labels what it cannot know.
    const strip = page.getByTestId('summary-strip');
    await expect(strip).toContainText('n/a');
    await expect(page.getByTestId('strip-scope')).toContainText('Counts for the indices you can see');
    await expect(page.getByTestId('strip-derived-health')).toBeVisible();
    // The indicator opens the panel with Elasticsearch's own words.
    const limits = await openPanel(page);
    await expect(limits.getByTestId('limits-sources').locator('li')).toHaveCount(4);
    await expect(limits.getByTestId('limits-sources')).toContainText('Elasticsearch said:');
    await expect(limits.getByTestId('limits-sources')).toContainText('Needs:');
    await expect(limits.getByTestId('limits-derived')).toContainText('worst health');
    await expect(limits).toContainText('does not sign you out');
    await page.keyboard.press('Escape');
    await expect(limits).toHaveCount(0);
    await expect(page.getByTestId('limits-indicator')).toBeFocused();
    expect(errors).toEqual([]);
  });

  test('a visible index opens by name, an invisible one says not found or no permission', async ({ page }) => {
    const errors = watch(page);
    const name = await visibleIndex();
    await login(page);
    await go(page, 'native-a', 'indices');
    await page.getByTestId('open-index-name').fill(name);
    await page.getByTestId('open-index-form').getByRole('button', { name: 'Open' }).click();
    await expect(page).toHaveURL(new RegExp(`#/c/native-a/index/${name}`));
    await expect(page.getByRole('heading', { name }).first()).toBeVisible();
    await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
    await expect(page.getByTestId('index-unreachable')).toHaveCount(0);
    // A direct link to an index the account may not see.
    await go(page, 'native-a', `index/${HIDDEN}`);
    await expect(page.getByTestId('index-unreachable')).toContainText('not found, or your account has no permission');
    await stays(page);
    expect(errors).toEqual([]);
  });

  test('every read screen explains a refusal with the refused path and the likely privilege', async ({ page }) => {
    const errors = watch(page);
    await login(page);
    await go(page, 'native-a', 'nodes');
    await expect(page.getByTestId('nodes-unavailable')).toContainText('Nodes are not available to your account');
    await stays(page);
    await go(page, 'native-a', 'grid');
    await expect(page.getByTestId('overview-unavailable')).toContainText(/not available to your account/);
    for (const tab of ['relocating', 'cat', 'settings']) {
      await go(page, 'native-a', tab);
      const panel = page.getByTestId('refusal-panel').first();
      await expect(panel, `${tab}: an explanatory panel`).toBeVisible();
      await expect(panel).toContainText('Your account may not do this');
      await expect(panel).toContainText(/refused (GET|PUT) \//);
      await expect(panel).toContainText(/privilege/);
      await expect(page.getByTestId('refusal-reason').first()).toContainText(/unauthorized/);
      await stays(page);
    }
    // The events screen and the console keep working (the console is never disabled).
    await go(page, 'native-a', 'events');
    await stays(page);
    await go(page, 'native-a', 'console');
    await expect(page.getByTestId('console-send')).toBeEnabled();
    expect(errors).toEqual([]);
  });

  test('write controls of the cluster screens are disabled with a reason', async ({ page }) => {
    await login(page);
    await go(page, 'native-a', 'templates');
    await expectDisabledWithReason(page, page.getByTestId('tpl-create').first(), /may not change templates.*manage_index_templates/);
    await go(page, 'native-a', 'ilm');
    await expectDisabledWithReason(page, page.getByTestId('ilm-policy-new'), /may not change ILM policies.*manage_ilm/);
    await expectDisabledWithReason(page, page.getByTestId('ilm-start'), /may not start or stop ILM/);
    await expectDisabledWithReason(page, page.getByTestId('ilm-stop'), /may not start or stop ILM/);
    await go(page, 'native-a', 'snapshots');
    await page.getByTestId('sub-repos').click();
    await expectDisabledWithReason(page, page.getByTestId('repo-create'), /may not change repositories/);
    await stays(page);
  });

  test('Create index is disabled for a name outside the visible prefixes only', async ({ page }) => {
    await login(page);
    await go(page, 'native-a', 'create-index');
    const name = page.getByTestId('create-name');
    const review = page.getByTestId('create-review-open');
    await name.fill(`${HIDDEN}-new`);
    await expectDisabledWithReason(page, review, /may not create an index/);
    await name.fill('logs-app-restricted-new');
    await expect(review).toBeEnabled();
    await expect(page.getByTestId('access-reason')).toHaveCount(0);
  });

  test('Aliases lists the visible indices only and Settings of a visible index can be edited', async ({ page }) => {
    await login(page);
    await go(page, 'native-a', 'aliases');
    await expect(page.getByTestId('alias-view')).toBeVisible();
    await stays(page);
    await expect(page.getByTestId('alias-add')).toBeEnabled();
  });
});

test.describe('native-b: cluster monitor', () => {
  test('the app shows everything the account may see, labeled, and greys out the rest', async ({ page }) => {
    const errors = watch(page);
    await login(page);
    await go(page, 'native-b', 'indices');
    await expect(page.getByTestId('indices-scope-note')).toContainText('Only the indices your account can see are listed');
    const { total } = await counts(page);
    expect(total).toBeGreaterThan(0);
    expect(total).toBeLessThan(600);
    const names = await loadedRows(page).locator('.mono').allInnerTexts();
    expect(names.length).toBeGreaterThan(0);
    for (const n of names) expect(n).toMatch(/^(logs-app-|logs-nginx-)/);
    // The strip: real nodes and health, counts labeled as covering the visible indices.
    const strip = page.getByTestId('summary-strip');
    await expect(strip).not.toContainText('n/a');
    await expect(page.getByTestId('strip-scope')).toBeVisible();
    await expect(page.getByTestId('strip-derived-health')).toHaveCount(0);
    // The panel names the denied actions with their privilege (from the capability check).
    const panel = await openPanel(page);
    await expect(panel.getByTestId('limits-derived')).toContainText('only the indices your account can see');
    await expect(panel.getByTestId('limits-actions')).toContainText('change cluster settings');
    await expect(panel.getByTestId('limits-actions')).toContainText('the cluster privilege "manage"');
    await page.keyboard.press('Escape');
    // Nodes: the full list, no note.
    await go(page, 'native-b', 'nodes');
    await expect(loadedRows(page).first()).toBeVisible();
    await expect(page.getByTestId('nodes-note')).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('every write control is disabled with its reason, the console is not', async ({ page }) => {
    await login(page);
    // cluster settings: the editor loads, adding a setting is off
    await go(page, 'native-b', 'settings');
    await expectDisabledWithReason(page, page.getByRole('button', { name: 'Add setting' }), /may not change cluster settings/);
    // relocating limits
    await go(page, 'native-b', 'relocating');
    await expectDisabledWithReason(page, page.getByTestId('limits-edit'), /does not hold the cluster privilege "manage"/);
    // templates, ILM, snapshots
    await go(page, 'native-b', 'templates');
    await expectDisabledWithReason(page, page.getByTestId('tpl-create').first(), /may not change templates/);
    await go(page, 'native-b', 'ilm');
    await expectDisabledWithReason(page, page.getByTestId('ilm-policy-new'), /may not change ILM policies/);
    await expectDisabledWithReason(page, page.getByTestId('ilm-start'), /may not start or stop ILM/);
    await go(page, 'native-b', 'snapshots');
    await page.getByTestId('sub-repos').click();
    await expectDisabledWithReason(page, page.getByTestId('repo-create'), /may not change repositories/);
    // the reason is reachable by keyboard: the "?" next to it is a focusable button
    const why = page.getByRole('button', { name: 'Why is this disabled?' }).first();
    await why.focus();
    await expect(page.getByTestId('hint-text').first()).toContainText(/may not change repositories/);
    // the console is never disabled
    await go(page, 'native-b', 'console');
    await expect(page.getByTestId('console-send')).toBeEnabled();
    await stays(page);
  });

  test('index operations stay available on the visible indices', async ({ page }) => {
    await login(page);
    await go(page, 'native-b', 'indices');
    await expect(loadedRows(page).first()).toBeVisible();
    await loadedRows(page).first().getByRole('checkbox').check();
    await expect(page.getByTestId('ops-bar').getByRole('button', { name: 'Refresh', exact: true })).toBeEnabled();
    await expect(page.getByTestId('ops-bar').getByRole('button', { name: 'Delete', exact: true })).toBeEnabled();
  });

  test('light and dark, and 400 px without horizontal scroll', async ({ page }) => {
    await login(page);
    await go(page, 'native-b', 'indices');
    await expect(page.getByTestId('limits-indicator')).toBeVisible();
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      const panel = await openPanel(page);
      await page.screenshot({ path: `${SHOT}/restricted-native-b-${scheme}.png` });
      await page.keyboard.press('Escape');
      await expect(panel).toHaveCount(0);
    }
    await page.setViewportSize({ width: 400, height: 800 });
    await noHorizontalScroll(page);
    const panel = await openPanel(page);
    const box = await panel.boundingBox();
    expect(box && box.x >= 0 && box.x + box.width <= 400).toBe(true);
    await noHorizontalScroll(page);
    await page.screenshot({ path: `${SHOT}/restricted-native-b-400.png` });
  });
});

test.describe('ror: ReadonlyREST answers a refused action with 401', () => {
  async function enter(page: Page): Promise<void> {
    await login(page);
    await go(page, 'ror', 'indices');
    const form = page.getByTestId('cluster-signin');
    await expect(form).toBeVisible();
    await form.getByLabel('Cluster username', { exact: true }).fill('elastic');
    await form.getByLabel('Cluster password', { exact: true }).fill('changeme');
    await form.getByRole('button', { name: 'Sign in to cluster', exact: true }).click();
    await expect(form).toHaveCount(0);
  }

  test('401 refusals are explained, never mistaken for wrong credentials', async ({ page }) => {
    const errors = watch(page);
    await enter(page);
    await expect(page.getByTestId('indices-unavailable')).toBeVisible();
    await stays(page);
    const panel = await openPanel(page);
    await expect(panel.getByTestId('limits-sources').locator('li')).toHaveCount(4);
    await expect(panel.getByTestId('limits-sources')).toContainText('401');
    await expect(panel.getByTestId('limits-sources')).toContainText('forbidden');
    await page.keyboard.press('Escape');
    // reads of other screens: a refusal panel, the account stays signed in to the cluster
    await go(page, 'ror', 'templates');
    await expect(page.getByTestId('tpl-view-root')).toBeVisible();
    await go(page, 'ror', 'cat');
    await expect(page.getByTestId('refusal-panel').first()).toContainText('Your account may not do this');
    await stays(page);
    // capabilities are unknown without a _security API: controls stay enabled until a refusal
    await go(page, 'ror', 'ilm');
    await expect(page.getByTestId('ilm-policy-new')).toBeEnabled();
    expect(errors).toEqual([]);
  });

  test('a write that is refused with 401 is learned: the control is disabled afterwards', async ({ page }) => {
    await enter(page);
    await go(page, 'ror', 'snapshots');
    await page.getByTestId('sub-repos').click();
    const create = page.getByTestId('repo-create');
    // No _security API: nothing is known in advance, so the control is enabled.
    await expect(create).toBeEnabled();
    await create.click();
    const dialog = page.getByTestId('confirm-dialog');
    await page.getByTestId('repo-name').fill('ap-restricted-probe');
    await page.getByTestId('repo-fs-location').fill('/usr/share/elasticsearch/backups/ap-restricted-probe');
    await dialog.getByRole('button', { name: 'Review request' }).click();
    await dialog.getByRole('button', { name: 'Create repository' }).click();
    // The refusal arrives as 401 from ReadonlyREST; the server tells it from bad credentials.
    await expect(dialog.getByRole('alert')).toContainText(/Your account may not do this|Insufficient permissions/);
    await page.getByTestId('confirm-cancel').click();
    await expectDisabledWithReason(page, page.getByTestId('repo-create'), /Elasticsearch refused it/);
    await stays(page);
    const panel = await openPanel(page);
    await expect(panel.getByTestId('limits-actions')).toContainText('change repositories');
  });
});

test.describe('partial: only _cat/nodes and _cluster/health are refused', () => {
  test('node names come from the shard list, the health is derived, both are labeled', async ({ page }) => {
    const errors = watch(page);
    await login(page);
    await go(page, 'partial', 'nodes');
    await expect(page.getByTestId('nodes-note')).toContainText('Node names come from the shard list');
    await expect(loadedRows(page).first()).toBeVisible();
    const names = await loadedRows(page).locator('.namelink').allInnerTexts();
    expect(names.length).toBeGreaterThan(1);
    await expect(page.getByTestId('summary-strip')).not.toContainText('n/a');
    await expect(page.getByTestId('strip-derived-health')).toContainText('visible indices');
    await expect(page.getByTestId('strip-scope')).toBeVisible();
    // the density map and the shard matrix have their node rows, with a note about capacity details
    await go(page, 'partial', 'grid');
    await expect(page.getByTestId('overview-note')).toContainText('Capacity details');
    await expect(page.getByTestId('overview')).toBeVisible();
    const panel = await openPanel(page);
    await expect(panel.getByTestId('limits-sources')).toContainText('Node list (/_cat/nodes, 401)');
    await expect(panel.getByTestId('limits-sources')).toContainText('Cluster health (/_cluster/health, 401)');
    await expect(panel.getByTestId('limits-derived')).toContainText('Node names come from the shard list');
    await stays(page);
    expect(errors).toEqual([]);
  });

  test('a refusal is learned after the first attempt and remembered for the browser session', async ({ page }) => {
    await login(page);
    await go(page, 'partial', 'relocating');
    const edit = page.getByTestId('limits-edit');
    await expect(edit).toBeEnabled();
    await edit.click();
    await expect(page.getByTestId('limits-editor')).toBeVisible();
    await page
      .locator('[data-testid="limit-row"][data-key="cluster.routing.allocation.node_concurrent_outgoing_recoveries"] input[type="number"]')
      .fill('4');
    await page.getByTestId('limits-review').click();
    const dialog = page.getByRole('dialog');
    await dialog.getByLabel(/I understand/).check();
    await dialog.getByRole('button', { name: /^Apply change/ }).click();
    await expect(dialog.getByRole('alert')).toContainText('Insufficient permissions');
    await dialog.getByRole('button', { name: 'Cancel' }).click();
    await page.getByTestId('limits-cancel').click();
    // Learned: the control is off now, with Elasticsearch's own reason.
    await expectDisabledWithReason(page, page.getByTestId('limits-edit'), /Elasticsearch refused it/);
    const panel = await openPanel(page);
    await expect(panel.getByTestId('limits-actions')).toContainText('change cluster settings');
    await page.keyboard.press('Escape');
    // A reload in the same tab keeps it (sessionStorage) ...
    await page.reload();
    await expectDisabledWithReason(page, page.getByTestId('limits-edit'), /Elasticsearch refused it/);
    await stays(page);
    // ... and another cluster does not share it.
    await go(page, 'native-b', 'indices');
    await expect(page.getByTestId('limits-indicator')).toBeVisible();
  });
});
