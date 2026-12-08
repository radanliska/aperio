import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The top menu: the order of the bar, the alphabetical members of each group, the entry a group menu focuses
 * on opening, and a tour that opens every one of the 22 screens (no error banner, no console error, no failed request).
 * Read only; any mock works.
 */
const nav = (page: Page) => page.getByTestId('nav');
const menu = (page: Page) => page.getByRole('menu');

interface Screen {
  route: string;
  label: string;
  group?: 'data' | 'monitor' | 'tools';
  /** A test id (or `css:<selector>`) that shows the screen has mounted. */
  ready?: string;
}

/** Every screen, in the order of the bar and, inside a group, alphabetical. */
const SCREENS: readonly Screen[] = [
  { route: 'grid', label: 'Overview', ready: 'overview' },
  { route: 'nodes', label: 'Nodes', ready: 'nodes-units-group' },
  { route: 'aliases', label: 'Aliases', group: 'data', ready: 'alias-view' },
  { route: 'create-index', label: 'Create index', group: 'data', ready: 'create-view' },
  { route: 'explorer', label: 'Data explorer', group: 'data', ready: 'explorer-view' },
  { route: 'datastreams', label: 'Data Streams', group: 'data', ready: 'ds-view-root' },
  { route: 'ilm', label: 'ILM', group: 'data', ready: 'ilm-view' },
  { route: 'indices', label: 'Indices', group: 'data', ready: 'css:.toolbar .count' },
  { route: 'snapshots', label: 'Snapshots', group: 'data', ready: 'snapshots-view' },
  { route: 'templates', label: 'Templates', group: 'data', ready: 'tpl-view-root' },
  { route: 'allocation', label: 'Allocation', group: 'monitor', ready: 'alloc-view' },
  { route: 'health', label: 'Health check', group: 'monitor', ready: 'health-view' },
  { route: 'ops', label: 'Performance', group: 'monitor', ready: 'ops-view' },
  { route: 'relocating', label: 'Relocating', group: 'monitor', ready: 'sub-active' },
  { route: 'searchanalysis', label: 'Search analysis', group: 'monitor', ready: 'searchanalysis-view' },
  { route: 'analysis', label: 'Analysis', group: 'tools', ready: 'analysis' },
  { route: 'capacity', label: 'Capacity planner', group: 'tools', ready: 'cap-view-root' },
  { route: 'cat', label: 'Cat', group: 'tools', ready: 'cat-api' },
  { route: 'forcemerge', label: 'Force merge advisor', group: 'tools', ready: 'forcemerge-view' },
  { route: 'settings', label: 'Settings' },
  { route: 'console', label: 'REST console', ready: 'console' },
  { route: 'events', label: 'Events', ready: 'events-count' },
];

const GROUPS = [
  { id: 'data', label: 'Data', default: 'indices' },
  { id: 'monitor', label: 'Monitor', default: 'health' },
  { id: 'tools', label: 'Tools', default: 'analysis' },
] as const;

test('the bar: Overview, Nodes, Data, Monitor, Tools, Settings, REST console, Events', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(nav(page)).toBeVisible();
  // The entries of the bar (links and group buttons) in document order, without the "Go to…" button.
  const labels = async () =>
    nav(page)
      .locator(':scope > a.entry, :scope > .group > button.entry')
      .evaluateAll((els) => els.map((e) => (e.firstChild?.textContent ?? e.textContent ?? '').trim()));
  await expect.poll(labels).toEqual(['Overview', 'Nodes', 'Data', 'Monitor', 'Tools', 'Settings', 'REST console', 'Events']);
  // Groups are buttons with a menu, the rest are links.
  for (const g of GROUPS) await expect(page.getByTestId(`nav-group-${g.id}`)).toHaveAttribute('aria-haspopup', 'menu');
  await expect(nav(page).getByRole('link')).toHaveText(['Overview', 'Nodes', 'Settings', 'REST console', 'Events']);
  // No debug-only screen while debug mode is off.
  await expect(nav(page).getByText('Diagnostics')).toHaveCount(0);
});

for (const g of GROUPS) {
  test(`the ${g.label} menu: members in alphabetical order, the default entry focused when opened by the keyboard`, async ({ page }) => {
    await login(page);
    await page.goto(`./#/c/${CLUSTER}/grid`);
    await page.getByTestId(`nav-group-${g.id}`).click();
    await expect(menu(page)).toBeVisible();
    const expected = SCREENS.filter((s) => s.group === g.id).map((s) => s.label);
    const shown = await menu(page).getByRole('menuitem').evaluateAll((els) => els.map((e) => (e.firstChild?.textContent ?? '').trim()));
    expect(shown).toEqual(expected);
    const sorted = [...shown].sort((a, b) => a.localeCompare(b, 'en', { sensitivity: 'base' }));
    expect(shown).toEqual(sorted);
    // A mouse click keeps the focus on the button (no entry looks hovered); the keyboard moves it into the menu.
    await expect(page.getByTestId(`nav-group-${g.id}`)).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(menu(page)).toHaveCount(0);
    await expect(page.getByTestId(`nav-group-${g.id}`)).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(page.getByTestId(`nav-item-${g.default}`)).toBeFocused();
    await page.keyboard.press('Escape');
  });
}

test('the groups hold 8 + 5 + 4 entries and the whole menu leads to 22 screens', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(nav(page).getByRole('link')).toHaveCount(5);
  let total = await nav(page).getByRole('link').count();
  for (const [id, n] of [['data', 8], ['monitor', 5], ['tools', 4]] as const) {
    await page.getByTestId(`nav-group-${id}`).click();
    await expect(menu(page).getByRole('menuitem')).toHaveCount(n);
    total += n;
    await page.keyboard.press('Escape');
  }
  expect(total).toBe(22);
  expect(SCREENS).toHaveLength(22);
});

test('smoke tour: every screen opens from the menu with no error banner, no console error, and no failed request', async ({ page }) => {
  test.setTimeout(240_000);
  const consoleErrors: string[] = [];
  const failed: string[] = [];
  let inflight = 0;
  const live = new Set<unknown>();
  await login(page);
  // Listen only from here: the sign-in itself answers 401 before the login.
  page.on('pageerror', (e) => consoleErrors.push(`pageerror: ${e.message}`));
  page.on('console', (m) => {
    // A 4xx is judged from its response below (the browser logs every one as a console error).
    if (m.type() === 'error' && !/Failed to load resource: the server responded with a status of 4\d\d/.test(m.text())) consoleErrors.push(`console: ${m.text()}`);
  });
  page.on('request', (r) => {
    if (r.url().includes('/events')) return; // the event stream stays open
    live.add(r);
    inflight = live.size;
  });
  const done = (r: { url(): string }) => {
    live.delete(r);
    inflight = live.size;
  };
  page.on('requestfinished', done);
  page.on('requestfailed', (r) => {
    done(r);
    // A screen that is left aborts its own requests: expected.
    if (!/ERR_ABORTED|NS_BINDING_ABORTED/.test(r.failure()?.errorText ?? '')) failed.push(`${r.failure()?.errorText} ${r.method()} ${new URL(r.url()).pathname}`);
  });
  page.on('response', (r) => {
    // A prefetch request is refused with 429 while the cluster is busy, by design (the client backs off); how often depends on the browser's timing.
    if (r.status() === 429 && r.request().headers()['x-aperio-prefetch']) return;
    if (r.status() >= 400) failed.push(`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`);
  });

  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(nav(page)).toBeVisible();

  const settle = async () => {
    await expect.poll(() => inflight).toBe(0);
    await page.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
    await expect.poll(() => inflight).toBe(0);
  };

  const opened: string[] = [];
  for (const s of SCREENS) {
    if (s.group) {
      await page.getByTestId(`nav-group-${s.group}`).click();
      await page.getByTestId(`nav-item-${s.route}`).click();
    } else {
      await nav(page).getByRole('link', { name: s.label, exact: true }).click();
    }
    await expect(page, s.label).toHaveURL(new RegExp(`#/c/${CLUSTER}/${s.route}(/|$)`));
    if (s.ready) await expect((s.ready.startsWith('css:') ? page.locator(s.ready.slice(4)) : page.getByTestId(s.ready)).first(), `${s.label} mounted`).toBeVisible();
    else await expect(page.getByRole('heading').first(), `${s.label} mounted`).toBeVisible();
    await settle();
    // The error banner of the app (ErrorView); an advisory warning of a screen also has role alert and is not one.
    await expect(page.locator('.error[role="alert"]'), `${s.label}: an error banner is showing`).toHaveCount(0);
    await expect(page.getByText('Coming soon'), `${s.label}: placeholder`).toHaveCount(0);
    await expect(page.getByTestId('cluster-signin'), `${s.label}: sign-in form`).toHaveCount(0);
    opened.push(s.label);
  }
  expect(opened).toHaveLength(22);

  // This mock answers every screen: any 4xx, 5xx, or network failure is a defect (add an exception here if a screen is meant to get one).
  expect(failed, 'failed requests during the tour').toEqual([]);
  expect(consoleErrors, 'console errors during the tour').toEqual([]);
});
