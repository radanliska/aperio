import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Performance screen (`#/c/<id>/ops`) against the mock with `--broken` (scripts/e2e.sh group
 * `performance`): thread pools, running tasks with the cancel flow, master queue, indexing
 * pressure, hot threads, and the findings strip that merges every source. The tests share one
 * mock (a cancelled task stays cancelled) and run in order. A second run of the file
 * (APERIO_E2E_VARIANT=restricted, clusters native-a and partial of scripts/e2e.sh group `ops-restricted`)
 * covers accounts that may not read the cluster. Nothing here depends on the clock:
 * numbers are only checked for their shape, rates by waiting until they appear.
 */
test.describe.configure({ mode: 'serial' });

const RESTRICTED = process.env['APERIO_E2E_VARIANT'] === 'restricted';


async function openPerformance(page: Page, sub = ''): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Performance');
  await expect(page.getByTestId('ops-view')).toBeVisible();
  if (sub) await page.getByTestId(`sub-${sub}`).click();
}

const findings = (page: Page) => page.getByTestId('ops-findings');

test.describe('default mock with --broken', () => {
  test.skip(RESTRICTED, 'the restricted run covers accounts with partial rights');

  test('the sub-tabs are all there and each one opens its panel', async ({ page }) => {
    await openPerformance(page);
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops$`));
    const panels: Array<[string, string]> = [
      ['pools', 'pools-panel'],
      ['tasks', 'tasks-panel'],
      ['queue', 'queue-panel'],
      ['pressure', 'pressure-panel'],
      ['threads', 'threads-panel'],
      ['rates', 'rates-panel'],
      ['hotspots', 'hotspots-panel'],
    ];
    await expect(page.getByRole('navigation', { name: 'Performance sections' }).getByRole('link')).toHaveCount(panels.length);
    for (const [sub, panel] of panels) {
      await page.getByTestId(`sub-${sub}`).click();
      await expect(page.getByTestId(panel)).toBeVisible();
      await expect(page.getByTestId(`sub-${sub}`)).toHaveAttribute('aria-current', 'page');
    }
  });

  test('thread pools: cards, table, sort, pool filter, and the pager', async ({ page }) => {
    await openPerformance(page);
    const cards = page.getByTestId('pools-cards').locator('li');
    await expect(cards.first()).toBeVisible();
    expect(await cards.count()).toBeGreaterThanOrEqual(8);
    await expect(cards.first()).toContainText('queue');
    await expect(cards.first()).toContainText('rejected/s');

    // The table of every node and pool is its own section, one click away; the cards are the summaries.
    await expect(page.getByTestId('pools-table')).toHaveCount(0);
    await page.getByTestId('pools-sub-nodes').click();
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/pools/nodes$`));
    await expect(cards).toHaveCount(0);
    const rows = page.getByTestId('pools-row');
    await expect(rows.first()).toBeVisible();
    const total = await page.getByTestId('pager-range').innerText();
    expect(total).toMatch(/^1–\d+ of \d+$/);
    const totalRows = Number(/of (\d+)$/.exec(total)![1]);
    expect(totalRows).toBeGreaterThan(50); // 12 nodes times ten pools

    // sort by the node name: ascending first, a second click turns it around
    const nodeHeader = page.getByRole('columnheader', { name: /^Node/ });
    await nodeHeader.getByRole('button').click();
    await expect(nodeHeader).toHaveAttribute('aria-sort', 'ascending');
    await expect.poll(async () => {
      const names = await rows.locator('td:first-child').allInnerTexts();
      return names.length > 1 && names.every((n, i) => i === 0 || names[i - 1]!.localeCompare(n) <= 0);
    }).toBe(true);
    await nodeHeader.getByRole('button').click();
    await expect(nodeHeader).toHaveAttribute('aria-sort', 'descending');

    // pager: 50 rows per page (the default is 100), Next, Previous
    await page.getByTestId('page-size').selectOption('50');
    await expect(page.getByTestId('pager-range')).toHaveText(`1–50 of ${totalRows}`);
    await expect(rows).toHaveCount(50);
    const prev = page.getByRole('button', { name: 'Previous page' });
    await expect(prev).toBeDisabled();
    await page.getByRole('button', { name: 'Next page' }).click();
    await expect(page.getByTestId('pager-range')).toHaveText(`51–${Math.min(100, totalRows)} of ${totalRows}`);
    await expect(page.getByText(/^Page 2 of \d+$/)).toBeVisible();
    await prev.click();
    await expect(page.getByTestId('pager-range')).toHaveText(`1–50 of ${totalRows}`);

    // pool filter: through the select, then back to all pools
    await page.getByTestId('pools-pool').selectOption('write');
    await expect(page.getByTestId('pager-range')).not.toHaveText(`1–50 of ${totalRows}`);
    await expect.poll(async () => new Set(await rows.locator('td.mono').allInnerTexts()).size).toBe(1);
    expect(await rows.locator('td.mono').first().innerText()).toBe('write');
    // a card name filters as well, and opens the table
    await page.getByTestId('pools-pool').selectOption('');
    await expect(page.getByTestId('pager-range')).toHaveText(`1–50 of ${totalRows}`);
    await page.getByTestId('pools-sub-pools').click();
    await page.getByTestId('pools-cards').getByRole('button', { name: 'search', exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/pools/nodes$`));
    await expect(page.getByTestId('pools-pool')).toHaveValue('search');
    await expect.poll(async () => new Set(await rows.locator('td.mono').allInnerTexts()).size).toBe(1);

    // a node filter that matches nothing says so
    await page.getByTestId('pools-node').fill('no-such-node-anywhere');
    await expect(page.getByTestId('pools-empty')).toBeVisible();
  });

  test('thread pool sections have their own addresses, the last one is remembered, and both fit a 320 px window', async ({ page }) => {
    await openPerformance(page);
    const sections = page.getByRole('navigation', { name: 'Thread pool sections' });
    await expect(sections.getByRole('link')).toHaveText(['Pools', 'Nodes']);
    await expect(sections.getByRole('link', { name: 'Pools' })).toHaveAttribute('aria-current', 'page');
    await expect(page.getByTestId('pools-cards')).toBeVisible();
    await sections.getByRole('link', { name: 'Nodes' }).focus();
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ops/pools/nodes$`));
    await expect(sections.getByRole('link', { name: 'Nodes' })).toHaveAttribute('aria-current', 'page');
    await expect(page.getByTestId('pools-table')).toBeVisible();
    // remembered: leave and come back through the plain link
    await page.getByTestId('sub-tasks').click();
    await page.getByTestId('sub-pools').click();
    await expect(page.getByTestId('pools-table')).toBeVisible();
    // a deep link wins over the remembered one
    await page.goto(`./#/c/${CLUSTER}/ops/pools/pools`);
    await expect(page.getByTestId('pools-cards')).toBeVisible();
    await page.setViewportSize({ width: 320, height: 700 });
    for (const sub of ['pools', 'nodes']) {
      await page.goto(`./#/c/${CLUSTER}/ops/pools/${sub}`);
      await expect(page.getByTestId(sub === 'pools' ? 'pools-cards' : 'pools-table')).toBeVisible();
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      expect(overflow).toBeLessThanOrEqual(0);
    }
  });

  test('thread pool rates are dashes at first and numbers after more refreshes; the node name opens hot threads', async ({ page }) => {
    await openPerformance(page);
    await page.getByTestId('pools-sub-nodes').click();
    const rows = page.getByTestId('pools-row');
    await expect(rows.first()).toBeVisible();
    // the "completed per second" column is the 10th cell
    const rate = (i: number) => rows.nth(i).locator('td').nth(9);
    const note = page.getByTestId('pools-rates-note');
    // the very first sample cannot have rates (the screen may already have two when the findings strip ran first)
    if (await note.isVisible()) await expect(rate(0)).toHaveText('—');
    await expect
      .poll(
        async () => {
          await page.getByRole('button', { name: 'Refresh', exact: true }).click();
          await page.waitForTimeout(400);
          return (await note.count()) === 0 && /\/s$/.test((await rate(0).innerText()).trim());
        },
        { timeout: 60_000, intervals: [500] },
      )
      .toBe(true);
    await expect(page.getByRole('status').filter({ hasText: /samples over/ })).toBeVisible();

    const first = rows.first().locator('td a');
    const name = (await first.innerText()).trim();
    await first.click();
    await expect(page).toHaveURL(new RegExp(`/ops/threads/${encodeURIComponent(name)}`));
    await expect(page.getByTestId('threads-node')).toHaveValue(name);
  });

  test('running tasks: presets, filters, a cancellable reindex, and the totals', async ({ page }) => {
    await openPerformance(page, 'tasks');
    const rows = page.getByTestId('tasks-row');
    await expect(rows.first()).toBeVisible();
    const all = Number(/^(\d+) of/.exec((await page.getByTestId('tasks-total').innerText()).replace(/,/g, ''))![1]);
    expect(all).toBeGreaterThan(5);
    await expect(page.getByRole('heading', { name: 'By node' })).toBeVisible();
    await expect(page.getByRole('heading', { name: 'By action' })).toBeVisible();

    await page.getByTestId('preset-reindex').click();
    await expect(page.getByTestId('preset-reindex')).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(async () => (await rows.locator('td.mono:nth-child(2)').allInnerTexts()).every((a) => /reindex|by_query/.test(a))).toBe(true);
    const reindex = rows.filter({ hasText: 'indices:data/write/reindex' });
    await expect(reindex.first()).toBeVisible();
    await expect(reindex.first().getByTestId('task-cancel')).toBeEnabled();

    await page.getByTestId('preset-search').click();
    await expect.poll(async () => (await rows.locator('td.mono:nth-child(2)').allInnerTexts()).every((a) => a.includes('search'))).toBe(true);
    // bulk tasks have children
    await page.getByTestId('preset-bulk').click();
    await expect(page.getByTestId('tasks-children').first()).toBeVisible();
    await page.getByTestId('preset-all').click();

    // action filter (typed, applied after a pause) and the clear button
    await page.getByTestId('tasks-action').fill('forcemerge');
    await expect(rows.first()).toContainText('forcemerge');
    await expect.poll(async () => (await rows.locator('td.mono:nth-child(2)').allInnerTexts()).every((a) => a.includes('forcemerge'))).toBe(true);
    await page.getByRole('button', { name: 'Clear filters' }).click();
    await expect(page.getByTestId('tasks-action')).toHaveValue('');
    await expect.poll(async () => await rows.count()).toBeGreaterThan(5);
    // a node name from the summary becomes the node filter
    const nodeBtn = page.getByRole('heading', { name: 'By node' }).locator('xpath=..').getByRole('button').first();
    const node = (await nodeBtn.innerText()).trim();
    await nodeBtn.click();
    await expect(page.getByTestId('tasks-node')).toHaveValue(node);
    await expect.poll(async () => (await rows.locator('td:nth-child(1)').allInnerTexts()).every((n) => n.trim() === node)).toBe(true);
    // nothing matches a made-up action
    await page.getByTestId('tasks-action').fill('zzz-no-action');
    await expect(page.getByTestId('tasks-empty')).toBeVisible();
  });

  test('cancel a task: Keep running sends nothing, confirming cancels it and shows the result', async ({ page }) => {
    await openPerformance(page, 'tasks');
    const posts: string[] = [];
    page.on('request', (r) => {
      if (r.method() !== 'GET' && r.url().includes('/api/c/')) posts.push(`${r.method()} ${new URL(r.url()).pathname}`);
    });
    await page.getByTestId('preset-reindex').click();
    const row = page.getByTestId('tasks-row').filter({ hasText: 'indices:data/write/reindex' }).first();
    await expect(row).toBeVisible();
    const id = (await row.getAttribute('data-id'))!;
    await row.getByTestId('task-cancel').click();

    const dlg = page.getByTestId('confirm-dialog');
    await expect(dlg).toContainText('Cancel this task?');
    const facts = dlg.getByTestId('cancel-facts');
    await expect(facts).toContainText(id);
    await expect(facts).toContainText('indices:data/write/reindex');
    const req = dlg.getByTestId('task-cancel-request-line');
    await expect(req).toContainText('POST');
    await expect(req).toContainText('_cancel');
    await expect(req).toContainText(id.split(':')[1]!);
    await dlg.getByTestId('confirm-cancel').click();
    await expect(dlg).toBeHidden();
    expect(posts).toEqual([]);
    await expect(page.getByTestId('tasks-notice')).toHaveCount(0);

    // confirm now
    await row.getByTestId('task-cancel').click();
    await dlg.getByTestId('confirm-ok').click();
    await expect(dlg).toBeHidden();
    expect(posts).toHaveLength(1);
    expect(posts[0]).toMatch(/^POST .*\/tasks\/.*\/cancel$/);
    const notice = page.getByTestId('tasks-notice');
    await expect(notice).toContainText(`Cancellation of ${id} was requested for`);
    await expect(notice).toContainText('the task and its children');
    await notice.getByRole('button', { name: 'Dismiss' }).click();
    await expect(notice).toHaveCount(0);

    // the mock lists it as cancelled for 4 s, then it is gone; a refresh after that no longer has it
    await expect
      .poll(
        async () => {
          await page.getByTestId('tasks-refresh').click();
          await page.waitForTimeout(500);
          return await page.locator(`[data-testid="tasks-row"][data-id="${id}"]`).count();
        },
        { timeout: 30_000, intervals: [500] },
      )
      .toBe(0);
  });

  test('master queue, indexing pressure, and hot threads', async ({ page, context, browserName }) => {
    test.skip(browserName !== 'chromium', 'Browser limitation: only Chromium can grant the clipboard-read permission, so the copied text cannot be read back.');
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await openPerformance(page, 'queue');
    const stats = page.getByTestId('queue-stats');
    await expect(stats).toContainText('Pending');
    await expect(stats).toContainText('Longest wait');
    await expect(stats).toContainText('By priority');
    await expect(page.getByTestId('queue-table').locator('tbody tr').first()).toBeVisible();
    await expect(page.getByTestId('queue-table')).toContainText('URGENT'.toLowerCase());

    await page.getByTestId('sub-pressure').click();
    const rows = page.getByTestId('pressure-row');
    await expect(rows.first()).toBeVisible();
    await expect(rows.first().getByRole('meter')).toBeVisible();
    await expect(page.getByTestId('pressure-panel')).toContainText('Rejections in total');
    await expect(page.getByTestId('pressure-panel')).toContainText(/Rejections in total: [1-9]/); // --broken: the busy node rejects bulk requests

    // hot threads: nothing is requested until the button is clicked
    const requests: string[] = [];
    page.on('request', (r) => {
      if (r.url().includes('/hot-threads')) requests.push(r.url());
    });
    await page.getByTestId('sub-threads').click();
    await expect(page.getByTestId('threads-get')).toBeDisabled();
    await expect(page.getByTestId('threads-panel')).toContainText('Choose a node and click');
    await expect(page.getByTestId('threads-copy')).toHaveCount(0);
    // the node list comes from the indexing pressure answer
    await expect(page.locator('#ops-node-names option')).not.toHaveCount(0);
    const node = await page.locator('#ops-node-names option').first().getAttribute('value');
    await page.getByTestId('threads-node').fill(node!);
    await expect(page.getByTestId('threads-get')).toBeEnabled();
    expect(requests).toEqual([]);
    await page.getByTestId('threads-get').click();
    const text = page.getByTestId('threads-text');
    await expect(text).toContainText('Hot threads at');
    await expect(text).toContainText('cpu usage by thread');
    expect(requests).toHaveLength(1);
    await page.getByTestId('threads-copy').click();
    await expect(page.getByText('Copied.')).toBeVisible();
    const clip = await page.evaluate(() => navigator.clipboard.readText());
    expect(clip).toContain('Hot threads at');
    expect(clip).toBe(await text.locator('pre').innerText());
  });

  test('the findings strip carries every source, whichever panel is open', async ({ page }) => {
    await openPerformance(page);
    const strip = findings(page);
    // --broken: queue and rejections on the busy node, a long master queue, indexing pressure rejections
    await expect(strip.locator('li').first()).toBeVisible();
    await expect.poll(async () => await strip.locator('li').count()).toBeGreaterThanOrEqual(3);
    const text = async () => (await strip.innerText()).toLowerCase();
    await expect.poll(text).toMatch(/reject/);
    await expect(strip.locator('li.crit, li.warn').first()).toBeVisible();
    await expect(strip.locator('li').first()).toContainText(/^(Critical|Warning|Info|Note)/i);
    // the strip stays when another panel is open (it loads the sources that panel does not)
    await page.getByTestId('sub-queue').click();
    await expect(strip.locator('li').first()).toBeVisible();
    await expect.poll(async () => await strip.locator('li').count()).toBeGreaterThanOrEqual(3);
    await page.getByTestId('sub-tasks').click();
    await expect(strip.locator('li').first()).toBeVisible();
  });
});

test.describe('accounts with partial rights', () => {
  test.skip(!RESTRICTED, 'needs the restricted mocks');

  test('an account without cluster privileges gets a clear refusal on every panel, and the screen stays usable', async ({ page }) => {
    await login(page);
    await page.goto(`./#/c/native-a/ops`);
    await expect(page.getByTestId('ops-view')).toBeVisible();
    await expect(page).not.toHaveURL(/#\/login/);
    const refusal = page.getByTestId('refusal-panel');
    for (const sub of ['pools', 'tasks', 'queue', 'pressure', 'rates', 'hotspots']) {
      await page.getByTestId(`sub-${sub}`).click();
      await expect(page.getByTestId('ops-view').getByTestId('refusal-panel').first()).toBeVisible();
      await expect(page.getByTestId('ops-view').getByTestId('refusal-panel').first()).toContainText(/privilege|permission/i);
    }
    expect(await refusal.count()).toBeGreaterThan(0);
    // the findings strip says which sources could not be read instead of claiming that all is well
    await page.getByTestId('sub-pools').click();
    await expect(page.getByTestId('ops-findings-unavailable')).toContainText(/\d+ sources? unavailable/);
    await expect(page.getByTestId('ops-findings-unavailable')).toBeVisible();
    // the sub-tabs still work, nothing sent the user away
    await expect(page.getByTestId('nav')).toBeVisible();
  });

  test('an account that may read the tasks sees the list and the cancel buttons', async ({ page }) => {
    // cluster "partial" may do everything except read _cat/nodes and _cluster/health, so the tasks work
    await login(page);
    await page.goto(`./#/c/partial/ops/tasks`);
    await expect(page.getByTestId('tasks-panel')).toBeVisible();
    await expect(page.getByTestId('tasks-row').first()).toBeVisible();
    await expect(page.getByTestId('task-cancel').first()).toBeVisible();
    await expect(page.getByTestId('pager-range')).toBeVisible();
  });
});
