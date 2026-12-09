import { expect, test, type Page } from '@playwright/test';
import { goToTab } from './helpers';

/**
 * Authentication modes per cluster against the REAL dev stack (ES 8 and ES 9 with security), with
 * NO LDAP and no application login: `scripts/e2e.sh --real` starts ap-server with `--auth none`
 * and these predefined clusters.
 *
 *   APERIO_E2E_URL          that server
 *   APERIO_E2E_REAL_USER    Elasticsearch account (default elastic)
 *   APERIO_E2E_REAL_PASS    its password (default changeme)
 *   APERIO_E2E_OPEN_ES      "1" when the harness found an Elasticsearch WITHOUT security (http://localhost:9203 by
 *                       default) and configured it as cluster es8-open (mode none); the tests for it skip otherwise
 *
 *   APERIO_E2E_REAL_CLUSTERS  comma-separated ids of the basic clusters the harness configured (only the
 *                       ones reachable in this turn, since only one Elasticsearch cluster runs at a time);
 *                       default "es8-basic,es9-basic"
 *
 * Clusters: es8-basic (https://localhost:9201), es9-basic (https://localhost:9202), both mode basic
 * with `insecure = true` (self-signed certificates), and es8-open (mode none). Every test skips with the
 * reason when its cluster is not configured; the coverage is complete across the es8 and es9 turns.
 */
const USER = process.env['APERIO_E2E_REAL_USER'] ?? 'elastic';
const PASS = process.env['APERIO_E2E_REAL_PASS'] ?? 'changeme';
const OPEN_ES = process.env['APERIO_E2E_OPEN_ES'] === '1';
const CONFIGURED = (process.env['APERIO_E2E_REAL_CLUSTERS'] ?? 'es8-basic,es9-basic').split(',').filter(Boolean);
const has = (id: string) => CONFIGURED.includes(id);
const notConfigured = (id: string) => `${id} is not configured in this turn (its Elasticsearch is not running; only one cluster runs at a time)`;

test.skip(!process.env['APERIO_E2E_URL'], 'run through scripts/e2e.sh --real (needs APERIO_E2E_URL)');

const form = (page: Page) => page.getByTestId('cluster-signin');
const formError = (page: Page) => page.getByTestId('cluster-signin-error');
const signOutButton = (page: Page) => page.getByTestId('cluster-signout');
const strip = (page: Page) => page.getByTestId('summary-strip');

async function signIn(page: Page, user: string, pass: string): Promise<void> {
  await form(page).getByLabel('Cluster username', { exact: true }).fill(user);
  await form(page).getByLabel('Cluster password', { exact: true }).fill(pass);
  await form(page).getByRole('button', { name: 'Sign in to cluster', exact: true }).click();
}

/** The real cluster's overview data is on screen: the summary strip with its counts and the version in the top bar. */
async function expectData(page: Page, version: RegExp): Promise<void> {
  await expect(strip(page)).toContainText(/\d[\d,]*\s+Indices/);
  await expect(strip(page)).toContainText(/\d[\d,]*\s+Nodes/);
  await expect(strip(page)).toContainText(/\d[\d,]*\s+Shards/);
  await expect(page.locator('.topbar .ver')).toHaveText(version);
  await expect(page.getByRole('navigation', { name: 'Cluster sections' })).toBeVisible();
  await expect(form(page)).toHaveCount(0);
}

test.describe('native Elasticsearch accounts, no LDAP', () => {
  test('there is no application login at all', async ({ page }) => {
    await page.goto('./');
    await expect(page.getByRole('heading', { name: 'Predefined clusters' })).toBeVisible();
    expect(page.url()).not.toMatch(/#\/login/);
    await expect(page.getByLabel('Username', { exact: true })).toHaveCount(0);
    const me = await (await page.request.get('./api/auth/me')).json();
    expect(me).toMatchObject({ username: null, login_required: false });
    for (const id of ['es8-basic', 'es9-basic']) {
      await expect(page.getByTestId(`cluster-auth-badge-${id}`)).toHaveCount(has(id) ? 1 : 0);
      if (has(id)) await expect(page.getByTestId(`cluster-auth-badge-${id}`)).toHaveText('account');
    }
    await expect(page.getByTestId('cluster-auth-badge-es8-open')).toHaveCount(OPEN_ES ? 1 : 0);
    // The self-signed certificates are flagged, as always.
    for (const id of CONFIGURED) {
      await expect(page.locator('button.card', { hasText: id }).locator('.badge')).toBeVisible();
    }
    await page.screenshot({ path: 'e2e/screenshots/cluster-auth-real-connect.png', fullPage: true });
  });

  for (const [id, version] of [
    ['es8-basic', /ES 8\./],
    ['es9-basic', /ES 9\./],
  ] as const) {
    test(`${id}: wrong password is rejected, the right one shows the overview, sign-out returns to the form`, async ({ page }) => {
      test.skip(!has(id), notConfigured(id));
      await page.goto(`./#/c/${id}/grid`);
      await expect(form(page)).toBeVisible();
      await expect(strip(page)).toHaveCount(0);

      await signIn(page, USER, 'definitely-not-the-password');
      await expect(formError(page)).toHaveText('Wrong username or password for this cluster');
      await expect(form(page).getByLabel('Cluster username', { exact: true })).toHaveValue(USER);
      await expect(form(page).getByLabel('Cluster password', { exact: true })).toHaveValue('');
      await expect(strip(page)).toHaveCount(0);

      await signIn(page, USER, PASS);
      await expectData(page, version);
      await expect(signOutButton(page)).toBeVisible();
      const cookies = (await page.context().cookies()).filter((c) => c.name.startsWith('ap_t_'));
      expect(cookies).toHaveLength(1);
      expect(cookies[0]).toMatchObject({ httpOnly: true });
      // One cookie per browser tab (ap_t_<tab id>) for the whole API root; the cluster it is good for sits inside the ciphertext.
      expect(cookies[0]!.path).toMatch(/\/api\/$/);

      // The Indices tab lists real indices through the cluster's own account.
      await goToTab(page, 'Indices');
      await expect(page.locator('.count')).toHaveText(/\d+(?: of \d+)? indices/);
      await page.screenshot({ path: `e2e/screenshots/cluster-auth-real-${id}.png` });

      await signOutButton(page).click();
      await expect(form(page)).toBeVisible();
      await expect(strip(page)).toHaveCount(0);
      expect((await page.context().cookies()).filter((c) => c.name.startsWith('ap_t_'))).toHaveLength(0);
      expect((await page.request.get(`./api/c/${id}/summary`, { failOnStatusCode: false })).status()).toBe(401);
    });
  }

  test('a tab is signed in to one cluster at a time; another tab keeps its own cluster', async ({ page, context }) => {
    test.skip(!has('es8-basic') && !has('es9-basic'), 'neither es8-basic nor es9-basic is configured in this turn');
    const both = has('es8-basic') && has('es9-basic');
    const first = has('es8-basic') ? 'es8-basic' : 'es9-basic';
    const firstVer = first === 'es8-basic' ? /ES 8\./ : /ES 9\./;
    await page.goto(`./#/c/${first}/grid`);
    await signIn(page, USER, PASS);
    await expectData(page, firstVer);
    if (both) {
      // The same tab opening ES 9 asks for its account, and signing in replaces the sign-in to ES 8.
      await page.goto('./#/c/es9-basic/grid');
      await expect(form(page)).toBeVisible();
      await signIn(page, USER, PASS);
      await expectData(page, /ES 9\./);
      await page.goto('./#/c/es8-basic/grid');
      await expect(form(page)).toBeVisible();
      // A second tab (own tab id, same cookie jar) signs in to ES 8 independently of the first one.
      await signIn(page, USER, PASS);
      await expectData(page, /ES 8\./);
    }
    // A second tab (own tab id, same cookie jar) signs in on its own: with both clusters to the other
    // one, with a single cluster to the same one again.
    const second = both ? 'es9-basic' : first;
    const secondVer = second === 'es8-basic' ? /ES 8\./ : /ES 9\./;
    const other = await context.newPage();
    await other.goto(`./#/c/${second}/grid`);
    await expect(form(other)).toBeVisible();
    await signIn(other, USER, PASS);
    await expectData(other, secondVer);
    await page.reload();
    await expectData(page, firstVer);

    await signOutButton(other).click();
    await expect(form(other)).toBeVisible();
    await page.reload();
    await expectData(page, firstVer);
    await other.close();
  });

  test('es8-open (an Elasticsearch without security): opens with no prompt and shows data', async ({ page }) => {
    test.skip(!OPEN_ES, 'no Elasticsearch without security answered at http://localhost:9203 (start it by hand, see scripts/e2e.sh); es8-open is not configured');
    await page.goto('./');
    await page.locator('button.card', { hasText: 'es8-open' }).click();
    await expect(page).toHaveURL(/#\/c\/es8-open\/grid/);
    await expect(strip(page)).toContainText(/\d[\d,]*\s+Indices/);
    await expect(page.locator('.topbar .ver')).toHaveText(/ES \d+\./);
    await expect(form(page)).toHaveCount(0);
    await expect(page.getByTestId('cluster-needs-credentials')).toHaveCount(0);
    await expect(signOutButton(page)).toHaveCount(0);
    expect((await page.context().cookies()).filter((c) => c.name.startsWith('ap_t_'))).toHaveLength(0);
    await page.screenshot({ path: 'e2e/screenshots/cluster-auth-real-open.png' });
  });
});
