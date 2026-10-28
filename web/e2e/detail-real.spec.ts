import { expect, test } from '@playwright/test';

/**
 * Smoke pass of the stage 4 screens against a REAL Elasticsearch (the docker dev stack). Skipped
 * unless APERIO_E2E_REAL_CLUSTER names a predefined cluster of ap-server that points at it, and
 * APERIO_E2E_REAL_INDEX names an index that exists there (the test only reads settings, mappings,
 * stats, shards, cat and node data, and changes `index.refresh_interval` of that index and
 * resets it again).
 *
 *   APERIO_E2E_REAL_CLUSTER=es8 APERIO_E2E_REAL_INDEX=apdetail-test APERIO_E2E_URL=... npx playwright test e2e/detail-real.spec.ts
 *   APERIO_E2E_REAL_LIMITED_USER / APERIO_E2E_REAL_LIMITED_PASS: optional low-privilege user for a real 403 check.
 *
 * Fixtures (once per ES, P = 9201 or 9202; elastic/changeme):
 *   curl -sk -u elastic:changeme -X PUT https://localhost:P/apdetail-test -H 'Content-Type: application/json' -d '{"settings":{"number_of_shards":1,"number_of_replicas":0,"analysis":{"analyzer":{"my_an":{"type":"custom","tokenizer":"standard","filter":["lowercase"]}}}},"mappings":{"properties":{"title":{"type":"text","analyzer":"my_an","fields":{"raw":{"type":"keyword","ignore_above":256}}},"when":{"type":"date"},"user":{"properties":{"name":{"type":"keyword"},"age":{"type":"integer"}}},"tags":{"type":"nested","properties":{"k":{"type":"keyword"}}}},"runtime":{"day_of_week":{"type":"keyword","script":{"source":"emit(doc[\"when\"].value.dayOfWeekEnum.toString())"}}}}}'
 *   curl -sk -u elastic:changeme -X POST https://localhost:P/apdetail-test/_doc?refresh=true -H 'Content-Type: application/json' -d '{"title":"Hello World","when":"2026-10-29T10:00:00Z"}'
 *   curl -sk -u elastic:changeme -X POST https://localhost:P/_security/role/ap_limited -H 'Content-Type: application/json' -d '{"cluster":["monitor"],"indices":[{"names":["apdetail-*"],"privileges":["view_index_metadata"]}]}'
 *   curl -sk -u elastic:changeme -X POST https://localhost:P/_security/user/aplimited -H 'Content-Type: application/json' -d '{"password":"limited-pass-1","roles":["ap_limited"]}'
 */
const cluster = process.env['APERIO_E2E_REAL_CLUSTER'];
const index = process.env['APERIO_E2E_REAL_INDEX'] ?? 'apdetail-test';
const user = process.env['APERIO_E2E_USER'] ?? 'elastic';
const pass = process.env['APERIO_E2E_PASS'] ?? 'changeme';
const limitedUser = process.env['APERIO_E2E_REAL_LIMITED_USER'];
const limitedPass = process.env['APERIO_E2E_REAL_LIMITED_PASS'] ?? '';

test.skip(!cluster, 'APERIO_E2E_REAL_CLUSTER is not set');

async function signIn(page: import('@playwright/test').Page, u: string, p: string) {
  await page.goto('./');
  await page.getByLabel('Username').fill(u);
  await page.getByLabel('Password').fill(p);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).not.toHaveURL(/#\/login/);
}

test('real ES: index detail, settings edit, mappings, stats, shards, cat, cluster settings, node', async ({ page }) => {
  await signIn(page, user, pass);
  await page.goto(`./#/c/${cluster}/index/${index}`);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(index);
  const settings = page.getByRole('list', { name: 'Settings' });
  await expect(settings).toContainText('index.number_of_shards');
  await expect(settings).toContainText('index.analysis.analyzer.my_an.type');

  // Dynamic setting through the review dialog, then reset.
  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('index.refresh_interval');
  await page.getByLabel('Setting value').fill('7s');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(dialog).toBeHidden();
  const row = settings.getByRole('listitem').filter({ hasText: 'index.refresh_interval' });
  await expect(row).toContainText('7s');

  // A static setting is refused by the real ES, verbatim.
  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('index.codec');
  await page.getByLabel('Setting value').fill('best_compression');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(dialog.getByRole('alert')).toContainText(/non dynamic settings|index.codec/);
  await page.screenshot({ path: `e2e/screenshots/real-${cluster}-settings-error.png` });
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await page.getByRole('button', { name: 'Discard all' }).click();

  await page.getByPlaceholder('Search keys and values').fill('refresh_interval');
  await row.getByRole('button', { name: /^Reset index.refresh_interval/ }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  await dialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(dialog).toBeHidden();
  await expect(settings.getByRole('listitem').filter({ hasText: 'index.refresh_interval' })).toHaveCount(0);

  await page.getByRole('tab', { name: 'Mappings' }).click();
  const tree = page.getByRole('list', { name: 'Mapping fields' });
  await expect(tree).toContainText('title');
  await expect(tree).toContainText('day_of_week');
  await page.getByRole('button', { name: /Expand title/ }).click();
  await expect(tree).toContainText('raw');
  await expect(tree).toContainText('analyzer: my_an');
  await page.screenshot({ path: `e2e/screenshots/real-${cluster}-mappings.png` });

  await page.getByRole('tab', { name: 'Stats' }).click();
  await expect(page.getByRole('heading', { name: 'Indexing' })).toBeVisible();
  await expect(page.getByRole('row', { name: /^Documents/ }).first()).toContainText('1');
  await page.screenshot({ path: `e2e/screenshots/real-${cluster}-stats.png` });

  await page.getByRole('tab', { name: 'Shards' }).click();
  await expect(page.getByRole('list', { name: 'Shards' }).getByRole('listitem').first()).toContainText('started');

  // Cat: all 21 APIs answer (or fail with a visible, specific error), none blanks the screen.
  await page.goto(`./#/c/${cluster}/cat`);
  const select = page.getByTestId('cat-api');
  await expect(select.locator('option')).toHaveCount(21);
  const apis = await select.locator('option').allInnerTexts();
  const failed: string[] = [];
  for (const api of apis) {
    const answered = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith(`/cat/${api}`));
    await select.selectOption(api);
    const res = await answered;
    if (res.status() !== 200) failed.push(`${api}:HTTP ${res.status()}`);
    await expect(page.getByRole('table', { name: `_cat/${api}` })).toBeVisible();
    await expect(page.getByTestId('cat-count')).toHaveText(/^[\d,]+ rows$|^[\d,]+ of [\d,]+ rows$/);
  }
  console.log(`cat APIs on ${cluster}: ${apis.length} tried, problems: ${failed.join(', ') || 'none'}`);
  expect(failed).toEqual([]);
  await select.selectOption('shards');
  await expect(page.locator('.body [role="row"]').first()).toBeVisible();
  await page.screenshot({ path: `e2e/screenshots/real-${cluster}-cat.png` });

  // Cluster settings: every setting (about 900 keys, virtualized), dynamic ones editable.
  await page.goto(`./#/c/${cluster}/settings`);
  await expect(page.getByRole('heading', { name: 'Cluster settings' })).toBeVisible();
  await expect(page.getByTestId('cs-count')).toHaveText(/\d+ of \d{3,} shown/);
  const items = await page.getByRole('list', { name: 'Cluster settings' }).getByRole('listitem').count();
  expect(items).toBeLessThan(80);
  await page.getByTestId('cs-search').fill('cluster.routing.allocation.enable');
  await expect(page.getByRole('list', { name: 'Cluster settings' })).toContainText('cluster.routing.allocation.enable');
  await page.screenshot({ path: `e2e/screenshots/real-${cluster}-cluster-settings.png` });

  // Persistent cluster setting: add, review with acknowledgement, apply, reset (a benign key).
  await page.getByTestId('cs-search').fill('');
  await page.getByRole('button', { name: 'Add setting' }).click();
  await page.getByLabel('Setting name').fill('cluster.routing.allocation.node_concurrent_recoveries');
  await page.getByLabel('Setting value').fill('3');
  await page.getByRole('button', { name: 'Stage', exact: true }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  const cdialog = page.getByRole('dialog');
  await cdialog.getByLabel(/I understand/).check();
  await cdialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(cdialog).toBeHidden();
  const crow = page.locator('[data-key="cluster.routing.allocation.node_concurrent_recoveries"]');
  await expect(crow.getByTestId('cs-source')).toHaveText('persistent');
  await crow.getByRole('button', { name: /^Reset / }).click();
  await page.getByRole('button', { name: /Review and apply/ }).click();
  await cdialog.getByLabel(/I understand/).check();
  await cdialog.getByRole('button', { name: /Apply change/ }).click();
  await expect(cdialog).toBeHidden();
  await expect(crow.getByTestId('cs-source')).toHaveText('default');

  // Node detail.
  await page.goto(`./#/c/${cluster}/nodes`);
  await page.locator('.body [role="row"] a.namelink').first().click();
  await expect(page.getByTestId('node-gauges')).toContainText('JVM heap');
  await expect(page.getByRole('heading', { name: 'Thread pools' })).toBeVisible();
  await page.screenshot({ path: `e2e/screenshots/real-${cluster}-node.png` });
});

test('real ES: a user without monitor privileges gets a 403 with the privilege on stats only', async ({ page }) => {
  test.skip(!limitedUser, 'APERIO_E2E_REAL_LIMITED_USER is not set');
  await signIn(page, limitedUser!, limitedPass);
  await page.goto(`./#/c/${cluster}/index/${index}`);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(index);
  await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
  await page.getByRole('tab', { name: 'Mappings' }).click();
  await expect(page.getByRole('list', { name: 'Mapping fields' })).toContainText('title');
  await page.getByRole('tab', { name: 'Stats' }).click();
  const panel = page.locator('#panel');
  await expect(panel.getByRole('alert')).toContainText('Insufficient permissions');
  await expect(panel.getByRole('alert')).toContainText(/Missing privilege: monitor/);
  await page.screenshot({ path: `e2e/screenshots/real-${cluster}-stats-403.png` });
  // Settings still editable surface: the 403 on stats did not break the page.
  await page.getByRole('tab', { name: 'Settings' }).click();
  await expect(page.getByRole('list', { name: 'Settings' })).toContainText('index.number_of_shards');
});
