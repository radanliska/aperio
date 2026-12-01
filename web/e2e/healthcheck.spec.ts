import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Health check screen (`#/c/<id>/health`, menu Monitor > Health check). Three runs of this
 * file (scripts/e2e.sh group `healthcheck`):
 *
 *   default     the mock with 300 indices: red cluster, warnings, OK checks, five groups of dated
 *               data streams; a second server with `[health_check] disabled = [...]` for the
 *               "Disabled by configuration" line
 *   restricted  APERIO_E2E_VARIANT=restricted: accounts with partial rights (clusters native-a: no
 *               cluster privilege, partial: _cat/nodes and _cluster/health refused), where a call
 *               that is refused makes the check "Not checked" with the privilege and the
 *               ReadonlyREST action named, never a pass
 *
 * Only shapes and counts that follow from the mock's fixed data are asserted, no clock values.
 */
const RESTRICTED = process.env['APERIO_E2E_VARIANT'] === 'restricted';
const DISABLED_URL = process.env['APERIO_E2E_DISABLED_URL'] ?? '';

const STATUSES = ['critical', 'warning', 'ok', 'not_checked', 'not_used'] as const;
const LABEL: Record<string, string> = { critical: 'Critical', warning: 'Warning', ok: 'OK', not_checked: 'Not checked', not_used: 'Not used' };

async function openHealth(page: Page, cluster = CLUSTER): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${cluster}/grid`);
  await goToTab(page, 'Health check');
  await expect(page).toHaveURL(new RegExp(`#/c/${cluster}/health$`));
  await expect(page.getByTestId('health-summary')).toBeVisible();
}

const chip = (page: Page, f: string) => page.getByTestId(`health-filter-${f}`);
const chipCount = async (page: Page, f: string) => Number((await chip(page, f).locator('.n').innerText()).trim());
const check = (page: Page, id: string) => page.getByTestId(`health-check-${id}`);
const checkRows = (page: Page) => page.locator('[data-testid^="health-check-"]');

/** Relative luminance contrast of two colors given as computed CSS (rgb() or color(srgb ...)). */
function channels(css: string): number[] {
  const nums = (css.match(/-?\d*\.?\d+(?:e-?\d+)?/g) ?? []).map(Number);
  if (css.startsWith('color(')) return nums.slice(-3).length === 3 && nums.length >= 3 ? nums.slice(0, 3).map((v) => v * 255) : [0, 0, 0];
  return nums.slice(0, 3);
}
function luminance([r, g, b]: number[]): number {
  const f = (v: number) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * f(r!) + 0.7152 * f(g!) + 0.0722 * f(b!);
}
function contrast(a: string, b: string): number {
  const [l1, l2] = [luminance(channels(a)), luminance(channels(b))].sort((x, y) => y - x);
  return (l1! + 0.05) / (l2! + 0.05);
}

test.describe('default mock', () => {
  test.skip(RESTRICTED, 'the restricted run covers the refused calls');

  test('summary bar, filter chips with counts, and the list follow each other', async ({ page }) => {
    await openHealth(page);
    const bar = page.getByTestId('health-summary');
    await expect(bar).toContainText(/\d+ critical, \d+ warnings?, \d+ OK/);
    await expect(bar).toHaveClass(/critical/);

    const counts: Record<string, number> = {};
    for (const f of ['all', ...STATUSES]) counts[f] = await chipCount(page, f);
    expect(counts['all']).toBe(26);
    expect(counts['critical']! + counts['warning']! + counts['ok']! + counts['not_checked']! + counts['not_used']!).toBe(26);
    expect(counts['critical']).toBeGreaterThan(0);
    expect(counts['warning']).toBeGreaterThan(0);
    expect(counts['ok']).toBeGreaterThan(0);
    await expect(bar).toContainText(`${counts['critical']} critical`);
    await expect(bar).toContainText(`${counts['ok']} OK`);

    await expect(chip(page, 'all')).toHaveAttribute('aria-pressed', 'true');
    await expect(checkRows(page)).toHaveCount(26);
    for (const f of ['critical', 'warning', 'ok']) {
      await chip(page, f).click();
      await expect(chip(page, f)).toHaveAttribute('aria-pressed', 'true');
      await expect(checkRows(page)).toHaveCount(counts[f]!);
      await expect(page.locator(`li.check.${f}`)).toHaveCount(counts[f]!);
      await expect(page.locator('.badge').first()).toHaveText(LABEL[f]!);
    }
    // nothing is "not checked" on a full account: the empty state says so
    await chip(page, 'not_checked').click();
    await expect(page.getByTestId('health-empty')).toHaveText('No check has this status.');
    await chip(page, 'all').click();
    // the worst come first
    const first = await page.locator('[data-testid^="health-check-"] .badge').first().innerText();
    expect(first).toBe('Critical');
  });

  test('critical checks are open at first, others expand, and every check with a problem links to the screen that fixes it', async ({ page }) => {
    await openHealth(page);
    const status = check(page, 'cluster_status');
    await expect(status.getByRole('button', { name: /Cluster status/ }).first()).toHaveAttribute('aria-expanded', 'true');
    await expect(status).toContainText('Why it matters');
    await expect(status.getByRole('table')).toContainText('Unassigned shards');
    await expect(status.getByRole('link', { name: 'Open Indices' })).toHaveAttribute('href', `#/c/${CLUSTER}/indices`);

    const warn = check(page, 'zero_replicas');
    const head = warn.locator('button.head');
    await expect(head).toHaveAttribute('aria-expanded', 'false');
    await expect(warn.locator('.body')).toHaveCount(0);
    await head.click();
    await expect(head).toHaveAttribute('aria-expanded', 'true');
    await expect(warn.locator('.body table tbody tr').first()).toBeVisible();
    await head.click();
    await expect(warn.locator('.body')).toHaveCount(0);

    // links: the screen names and routes
    const links: Array<[string, string, RegExp]> = [
      ['pending_tasks', 'Open Performance', /\/ops\/queue$/],
      ['indexing_pressure', 'Open Performance', /\/ops\/pressure$/],
      ['ilm', 'Open ILM', /\/ilm$/],
      ['datastream_dated_names', 'Open Data Streams', /\/datastreams$/],
      ['heap', 'Open Nodes', /\/nodes$/],
    ];
    for (const [id, label, href] of links) {
      const c = check(page, id);
      if ((await c.locator('.body').count()) === 0) await c.locator('button.head').click();
      const a = c.getByRole('link', { name: label });
      await expect(a).toBeVisible();
      expect(await a.getAttribute('href')).toMatch(href);
    }
    // following one lands on that screen
    await check(page, 'pending_tasks').getByRole('link', { name: 'Open Performance' }).click();
    await expect(page.getByTestId('queue-panel')).toBeVisible();
  });

  test('the hint lists all 26 checks with their reason', async ({ page }) => {
    await openHealth(page);
    const about = page.getByTestId('health-about');
    await expect(about).not.toHaveAttribute('open', '');
    await expect(about.locator('dt').first()).toBeHidden();
    await about.locator('summary').click();
    await expect(about).toHaveAttribute('open', '');
    await expect(about.locator('dt').first()).toBeVisible();
    await expect(about.locator('dt')).toHaveCount(26);
    await expect(about.locator('dd')).toHaveCount(26);
    await expect(about).toContainText('Dated data stream names');
    await expect(about).toContainText('Indices without an ILM policy');
    await expect(about.locator('dd').first()).not.toBeEmpty();
    await page.getByRole('button', { name: 'About the health check' }).hover();
    await expect(page.getByText('A check that cannot run is shown as not checked, never as OK.')).toBeVisible();
  });

  test('hiding a check in this browser persists across a reload, and "show" brings it back', async ({ page }) => {
    await openHealth(page);
    const all = await chipCount(page, 'all');
    const cpu = check(page, 'cpu');
    await expect(cpu).toBeVisible();
    const before = await chipCount(page, 'ok');
    await page.getByTestId('health-hide-cpu').click();
    await expect(cpu).toHaveCount(0);
    await expect(page.getByTestId('health-hidden-line')).toContainText('1 check hidden:');
    await expect(checkRows(page)).toHaveCount(all - 1);
    expect(await chipCount(page, 'ok')).toBe(before - 1);
    expect(await chipCount(page, 'all')).toBe(all - 1);

    await page.getByTestId('health-hide-heap').click();
    await expect(page.getByTestId('health-hidden-line')).toContainText('2 checks hidden:');

    await page.reload();
    await expect(page.getByTestId('health-summary')).toBeVisible();
    await expect(check(page, 'cpu')).toHaveCount(0);
    await expect(check(page, 'heap')).toHaveCount(0);
    await expect(page.getByTestId('health-hidden-line')).toContainText('2 checks hidden:');
    expect(await page.evaluate(() => JSON.parse(localStorage.getItem('ap.healthcheck.hidden') ?? '[]'))).toEqual(expect.arrayContaining(['cpu', 'heap']));

    await page.getByTestId('health-show-hidden').click();
    await expect(page.getByTestId('health-hidden-line')).toHaveCount(0);
    await expect(check(page, 'cpu')).toBeVisible();
    await expect(check(page, 'heap')).toBeVisible();
    expect(await chipCount(page, 'all')).toBe(all);
    expect(await page.evaluate(() => JSON.parse(localStorage.getItem('ap.healthcheck.hidden') ?? '[]'))).toEqual([]);
  });

  test('the dated data streams check names the group and the forecast', async ({ page }) => {
    await openHealth(page);
    const c = check(page, 'datastream_dated_names');
    await expect(c.locator('.badge')).toHaveText('Critical');
    const body = c.locator('.body');
    await expect(body).toContainText('The forecast is an estimate');
    const group = body.locator('tbody tr').filter({ hasText: 'logs-dated-<date>' });
    await expect(group).toHaveCount(1);
    await expect(group).toContainText('forecast: grows without limit');
    await expect(group).toContainText('30');
    // a group with an ILM delete levels off, one without deletion keeps growing, and a young group has no forecast
    await expect(body.locator('tbody tr').filter({ hasText: 'traces-dated-<date>' })).toContainText('steady state');
    await expect(body.locator('tbody tr').filter({ hasText: 'metrics-dated-<date>' })).toContainText('no deletion');
    await expect(body.locator('tbody tr').filter({ hasText: 'backfill-dated-<date>' })).toContainText('not enough history');
    // the inputs of an estimate sit in the tooltip of the row
    expect(await group.getAttribute('title')).toContain('Forecast (an estimate, not a measurement)');
  });

  test('the status bubbles have classes and enough contrast against their background', async ({ page }) => {
    await openHealth(page);
    for (const s of ['critical', 'warning', 'ok']) {
      const badge = page.locator(`li.check.${s} .badge.${s}`).first();
      await expect(badge).toBeVisible();
      const [fg, bg] = await badge.evaluate((el) => {
        const cs = getComputedStyle(el);
        return [cs.color, cs.backgroundColor];
      });
      expect(bg, `${s} bubble has a background`).not.toBe('rgba(0, 0, 0, 0)');
      expect(contrast(fg, bg), `${s}: ${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
    }
    // the text is there too, so the color is never the only signal
    await expect(page.locator('li.check.critical .badge.critical').first()).toHaveText('Critical');
  });

  test('a refresh runs the checks again and updates the time', async ({ page }) => {
    await openHealth(page);
    await expect(page.locator('.when')).toContainText('Checked');
    const requests: string[] = [];
    page.on('request', (r) => {
      if (r.url().endsWith('/healthcheck')) requests.push(r.url());
    });
    await page.getByTestId('health-refresh').click();
    await expect.poll(() => requests.length).toBe(1);
    await expect(page.getByTestId('health-refresh')).toBeEnabled();
    await expect(page.getByTestId('health-summary')).toBeVisible();
  });
});

test.describe('a check disabled by configuration', () => {
  test.skip(RESTRICTED || !DISABLED_URL, 'needs the server with [health_check] disabled');
  test.use({ baseURL: DISABLED_URL || undefined });

  test('is named under the hint and never runs; nothing in the browser can bring it back', async ({ page }) => {
    await openHealth(page);
    await expect(page.getByTestId('health-disabled')).toHaveText('Disabled by configuration: Many tiny shards, CPU usage');
    await expect(check(page, 'tiny_shards')).toHaveCount(0);
    await expect(check(page, 'cpu')).toHaveCount(0);
    await expect(check(page, 'heap')).toBeVisible();
    expect(await chipCount(page, 'all')).toBe(24);
    // hiding another check works next to it
    await page.getByTestId('health-hide-heap').click();
    await expect(page.getByTestId('health-hidden-line')).toContainText('1 check hidden:');
    await expect(page.getByTestId('health-disabled')).toBeVisible();
  });
});

test.describe('accounts with partial rights', () => {
  test.skip(!RESTRICTED, 'needs the restricted mocks');

  test('refused calls make the check "Not checked" and name the privilege and the ReadonlyREST action', async ({ page }) => {
    await openHealth(page, 'partial');
    const bar = page.getByTestId('health-summary');
    await expect(bar).toContainText(/\d+ not checked/);
    const nc = await chipCount(page, 'not_checked');
    expect(nc).toBe(8); // the node list and the calls that need it
    // a refused check is never counted as OK
    await expect(bar).not.toHaveClass(/ok/);
    await chip(page, 'not_checked').click();
    await expect(checkRows(page)).toHaveCount(nc);
    await expect(page.locator('li.check.not_checked')).toHaveCount(nc);

    const heap = check(page, 'heap');
    await heap.locator('button.head').click();
    await expect(heap).toContainText('Not checked means the check could not run');
    const needs = page.getByTestId('health-needs-heap');
    await expect(needs).toContainText('Needs:');
    await expect(needs).toContainText('GET _cat/nodes');
    await expect(needs).toContainText('Elastic with security: the cluster privilege "monitor".');
    await expect(needs).toContainText('ReadonlyREST: allow the action cluster:monitor/*.');

    // a check with two refused calls lists both
    const disk = check(page, 'disk_watermarks');
    await disk.locator('button.head').click();
    const diskNeeds = page.getByTestId('health-needs-disk_watermarks');
    await expect(diskNeeds).toContainText('GET _cat/nodes');
    await expect(diskNeeds).toContainText('GET _cluster/settings');
    await expect(diskNeeds).toContainText('cluster:monitor/settings');

    // the checks that could run still did
    await chip(page, 'ok').click();
    expect(await checkRows(page).count()).toBeGreaterThan(0);
    await expect(page.locator('li.check.not_checked')).toHaveCount(0);
    await expect(page).not.toHaveURL(/#\/login/);
  });

  test('an account without any cluster privilege sees almost everything as not checked, and the screen still works', async ({ page }) => {
    await openHealth(page, 'native-a');
    await expect(page.getByTestId('health-summary')).toContainText(/\d+ not checked/);
    expect(await chipCount(page, 'not_checked')).toBeGreaterThan(15);
    const shards = check(page, 'unassigned_shards');
    await shards.locator('button.head').click();
    await expect(shards.locator('.badge')).toHaveText('Not checked');
    await expect(shards.locator('.sum')).toContainText('No privilege to read the shard list');
    const needs = page.getByTestId('health-needs-unassigned_shards');
    await expect(needs).toContainText('GET _cat/shards');
    await expect(needs).toContainText('ReadonlyREST: allow the actions cluster:monitor/state and indices:monitor/stats.');
    // a hidden check is still hidden here; filters and the hint work as well
    await page.getByTestId('health-hide-unassigned_shards').click();
    await expect(check(page, 'unassigned_shards')).toHaveCount(0);
    await page.getByTestId('health-show-hidden').click();
    await expect(check(page, 'unassigned_shards')).toBeVisible();
    await page.getByTestId('health-about').locator('summary').click();
    await expect(page.getByTestId('health-about').locator('dt')).toHaveCount(26);
  });
});
