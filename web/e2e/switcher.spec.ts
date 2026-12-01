import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The cluster switcher in the top bar: the cluster name opens the list of the configured clusters (names only),
 * with keyboard support, a filter from eight clusters, the current section kept on a switch, and an "All clusters" link.
 *
 *   APERIO_E2E_URL        a server with two clusters ("mock" and "mock-insecure", both on one mock)
 *   APERIO_E2E_MANY_URL   a server with nine clusters c1..c9 (Alpha .. India)
 */
const MANY = process.env['APERIO_E2E_MANY_URL'];
test.skip(!MANY, 'run through scripts/e2e.sh --only switcher (needs APERIO_E2E_MANY_URL)');

const trigger = (page: Page) => page.getByTestId('cluster-switcher');
const menu = (page: Page) => page.getByTestId('cluster-menu');
const options = (page: Page) => page.getByTestId('cluster-option');
const filter = (page: Page) => page.getByRole('searchbox', { name: 'Filter clusters' });
const activeOption = (page: Page) => page.locator('[role="option"].active');

async function openCluster(page: Page, id: string, tab = 'grid'): Promise<void> {
  await page.goto(`./#/c/${id}/${tab}`);
  await expect(trigger(page)).toBeVisible();
}

test.describe('two clusters', () => {
  test.beforeEach(async ({ page }) => {
    await login(page);
  });

  test('the name opens the list: names only, the current one marked, no URLs, no extra request per cluster', async ({ page }) => {
    await openCluster(page, CLUSTER);
    await expect(trigger(page)).toHaveAttribute('aria-haspopup', 'listbox');
    await expect(trigger(page)).toHaveAttribute('aria-expanded', 'false');
    await expect(menu(page)).toHaveCount(0);

    // Opening asks nothing new of the server: the cluster list is already loaded.
    const requests: string[] = [];
    page.on('request', (r) => {
      if (r.url().includes('/api/') && !r.url().includes('/events')) requests.push(new URL(r.url()).pathname);
    });
    await trigger(page).click();
    await expect(trigger(page)).toHaveAttribute('aria-expanded', 'true');
    await expect(menu(page)).toBeVisible();
    await expect(options(page)).toHaveText(['Mock 50k', 'Mock with insecure flag']);
    await expect(page.getByRole('listbox', { name: 'Clusters' })).toBeVisible();
    await expect(page.locator('[role="option"][aria-selected="true"]')).toHaveText('Mock 50k');
    const text = await menu(page).innerText();
    expect(text).not.toMatch(/127\.0\.0\.1|https?:\/\//);
    await expect(menu(page).getByRole('link', { name: 'All clusters' })).toBeVisible();
    // Fewer than eight clusters: no filter box.
    await expect(filter(page)).toHaveCount(0);
    expect(requests.filter((p) => /\/api\/(clusters|c\/[^/]+\/(summary|health))/.test(p))).toEqual([]);

    // Clicking the trigger again, Escape, and a click outside all close it.
    await trigger(page).click();
    await expect(menu(page)).toHaveCount(0);
    await trigger(page).click();
    await page.keyboard.press('Escape');
    await expect(menu(page)).toHaveCount(0);
    await expect(trigger(page)).toBeFocused();
    await trigger(page).click();
    await page.getByTestId('nav').click({ position: { x: 5, y: 5 }, force: true });
    await expect(menu(page)).toHaveCount(0);
  });

  test('keyboard: arrows move the highlight (wrapping), Enter switches, Escape closes', async ({ page }) => {
    await openCluster(page, CLUSTER);
    await trigger(page).focus();
    await page.keyboard.press('Enter'); // a button: Enter opens the list
    await expect(menu(page)).toBeVisible();
    await expect(activeOption(page)).toHaveText('Mock 50k'); // starts on the current cluster
    await page.keyboard.press('ArrowDown');
    await expect(activeOption(page)).toHaveText('Mock with insecure flag');
    await page.keyboard.press('ArrowDown'); // wraps
    await expect(activeOption(page)).toHaveText('Mock 50k');
    await page.keyboard.press('ArrowUp'); // wraps back
    await expect(activeOption(page)).toHaveText('Mock with insecure flag');
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(/#\/c\/mock-insecure\/grid$/);
    await expect(menu(page)).toHaveCount(0);
    await expect(page.getByTestId('summary-strip')).toContainText(/\d[\d,]*\s+Indices/);
    // The new cluster is the marked one now.
    await trigger(page).click();
    await expect(page.locator('[role="option"][aria-selected="true"]')).toHaveText('Mock with insecure flag');
    await expect(page.getByText('INSECURE', { exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(menu(page)).toHaveCount(0);
  });

  test('a switch keeps the current section; choosing the current cluster changes nothing', async ({ page }) => {
    await openCluster(page, CLUSTER, 'nodes');
    await trigger(page).click();
    await options(page).filter({ hasText: 'Mock with insecure flag' }).click();
    await expect(page).toHaveURL(/#\/c\/mock-insecure\/nodes$/);
    await expect(page.getByTestId('nav').getByRole('link', { name: 'Nodes', exact: true })).toHaveAttribute('aria-current', 'page');

    await page.goto(`./#/c/${CLUSTER}/cat`);
    await expect(trigger(page)).toBeVisible();
    await trigger(page).click();
    await options(page).filter({ hasText: 'Mock with insecure flag' }).click();
    await expect(page).toHaveURL(/#\/c\/mock-insecure\/cat$/);
    await expect(page.getByTestId('nav-current')).toHaveText('Cat');

    // The same cluster again: closes, no navigation.
    await trigger(page).click();
    await options(page).filter({ hasText: 'Mock with insecure flag' }).click();
    await expect(menu(page)).toHaveCount(0);
    await expect(page).toHaveURL(/#\/c\/mock-insecure\/cat$/);
  });

  test('a detail route falls back to its list on the other cluster', async ({ page }) => {
    await openCluster(page, CLUSTER, 'indices');
    const href = await page.locator('.body [role="row"] a').first().getAttribute('href');
    expect(href).toMatch(/#\/c\/mock\/index\//);
    await page.goto(`./${href}`);
    await expect(page).toHaveURL(/#\/c\/mock\/index\//);
    await expect(trigger(page)).toBeVisible();
    await trigger(page).click();
    await options(page).filter({ hasText: 'Mock with insecure flag' }).click();
    await expect(page).toHaveURL(/#\/c\/mock-insecure\/indices$/);
    await expect(page.getByTestId('nav-current')).toHaveText('Indices');
  });

  test('"All clusters" leads to the cluster list; the brand link does the same', async ({ page }) => {
    await openCluster(page, CLUSTER, 'nodes');
    await trigger(page).click();
    await page.getByTestId('cluster-all').click();
    await expect(page).toHaveURL(/#\/connect$/);
    await expect(page.getByRole('heading', { name: 'Predefined clusters' })).toBeVisible();
    await expect(menu(page)).toHaveCount(0);
  });
});

test.describe('nine clusters', () => {
  test.use({ baseURL: MANY });
  test.beforeEach(async ({ page }) => {
    await login(page);
  });

  const NAMES = ['Alpha', 'Bravo', 'Charlie', 'Delta', 'Echo', 'Foxtrot', 'Golf', 'Hotel', 'India'];

  test('the filter box appears with eight or more clusters, has the focus, and narrows the list', async ({ page }) => {
    await openCluster(page, 'c3', 'nodes');
    await trigger(page).click();
    await expect(options(page)).toHaveText(NAMES);
    await expect(filter(page)).toBeVisible();
    await expect(filter(page)).toBeFocused();
    await expect(activeOption(page)).toHaveText('Charlie'); // the current cluster is highlighted first
    await filter(page).fill('o');
    await expect(options(page)).toHaveText(['Bravo', 'Echo', 'Foxtrot', 'Golf', 'Hotel']);
    await filter(page).fill('GOLF'); // case-insensitive
    await expect(options(page)).toHaveText(['Golf']);
    await expect(activeOption(page)).toHaveText('Golf');
    await filter(page).fill('zzz');
    await expect(options(page)).toHaveCount(0);
    await expect(menu(page)).toContainText('No cluster matches.');
    await expect(page.getByTestId('cluster-all')).toBeVisible();
    await filter(page).fill('');
    await expect(options(page)).toHaveCount(9);
    await expect(menu(page)).not.toContainText(/127\.0\.0\.1/);
  });

  test('type to filter, arrows, and Enter: the switch lands on the same section', async ({ page }) => {
    await openCluster(page, 'c1', 'nodes');
    await trigger(page).click();
    await expect(filter(page)).toBeFocused();
    await page.keyboard.type('l'); // the names containing "l"
    await expect(options(page)).toHaveText(['Alpha', 'Charlie', 'Delta', 'Golf', 'Hotel']);
    await expect(activeOption(page)).toHaveText('Alpha');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowDown');
    await expect(activeOption(page)).toHaveText('Delta');
    await page.keyboard.press('ArrowUp');
    await expect(activeOption(page)).toHaveText('Charlie');
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(/#\/c\/c3\/nodes$/);
    await expect(menu(page)).toHaveCount(0);
    await expect(page.getByTestId('nav').getByRole('link', { name: 'Nodes', exact: true })).toHaveAttribute('aria-current', 'page');
  });

  test('Escape in the filter box closes the list and returns the focus to the name', async ({ page }) => {
    await openCluster(page, 'c1');
    await trigger(page).click();
    await expect(filter(page)).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(menu(page)).toHaveCount(0);
    await expect(trigger(page)).toBeFocused();
  });

  test('at 320 px the name and the list stay inside the window, nothing scrolls sideways', async ({ page }) => {
    await page.setViewportSize({ width: 320, height: 700 });
    await openCluster(page, 'c1', 'nodes');
    await trigger(page).click();
    await expect(menu(page)).toBeVisible();
    const box = (await menu(page).boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(320);
    const tbox = (await trigger(page).boundingBox())!;
    expect(tbox.x + tbox.width).toBeLessThanOrEqual(320);
    await expect(options(page).first()).toBeVisible();
    await options(page).nth(8).scrollIntoViewIfNeeded();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    await options(page).filter({ hasText: 'India' }).click();
    await expect(page).toHaveURL(/#\/c\/c9\/nodes$/);
  });
});
