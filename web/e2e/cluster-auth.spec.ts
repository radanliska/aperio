import AxeBuilder from '@axe-core/playwright';
import { expect, test, type BrowserContext, type Locator, type Page } from '@playwright/test';

/**
 * Authentication modes per cluster (login / basic / none), driven through the real UI against
 * two real ap-server processes and three small mock Elasticsearch servers. `scripts/e2e.sh --only
 * cluster-auth` starts everything with fresh processes:
 *
 *   APERIO_E2E_URL             server 1: `--auth none` (NO application login), clusters basic-a, basic-b, open-c, wrong-none
 *   APERIO_E2E_APP_LOGIN_URL   server 2: `--dev-auth` (an application login), clusters dbl-basic (basic), login-a (login)
 *   APERIO_E2E_APP_PUBLIC_URL  server 3: `--dev-auth` with the default public cluster list, clusters pub-basic (basic), pub-open (none), pub-login (login)
 *   APERIO_E2E_MOCK_A          mock A, accounts elastic / changeme
 *   APERIO_E2E_MOCK_B          mock B, accounts other / otherpass
 *   APERIO_E2E_MOCK_C          mock C, no security
 *   APERIO_E2E_MOCK_D          mock D, elastic / changeme but no _security API (405, like ReadonlyREST)
 *
 * The application login ("Username" / "Password" / "Sign in") and the cluster sign-in ("Cluster
 * username" / "Cluster password" / "Sign in to cluster") have overlapping labels, and Playwright
 * matches text as a substring by default: every label and button name below is `exact`.
 */
const NOLOGIN = process.env['APERIO_E2E_URL'];
const APP = process.env['APERIO_E2E_APP_LOGIN_URL'];
const PUBLIC = process.env['APERIO_E2E_APP_PUBLIC_URL'];
const MOCK_A = process.env['APERIO_E2E_MOCK_A'];
const MOCK_B = process.env['APERIO_E2E_MOCK_B'];
const MOCK_C = process.env['APERIO_E2E_MOCK_C'];
const MOCK_D = process.env['APERIO_E2E_MOCK_D'];

const A_USER = 'elastic';
const A_PASS = 'changeme';
const B_USER = 'other';
const B_PASS = 'otherpass';
const WRONG_TEXT = 'Wrong username or password for this cluster';
/** Each mock holds this many indices (scripts/e2e.sh starts them with --indices 200). */
const MIN_INDICES = 150;

test.skip(!NOLOGIN || !APP || !PUBLIC || !MOCK_A || !MOCK_B || !MOCK_C || !MOCK_D, 'run through scripts/e2e.sh --only cluster-auth (needs the APERIO_E2E_* variables)');

// ---------------------------------------------------------------- helpers

const form = (page: Page) => page.getByTestId('cluster-signin');
const formError = (page: Page) => page.getByTestId('cluster-signin-error');
const signOutButton = (page: Page) => page.getByTestId('cluster-signout');
const needsCredentials = (page: Page) => page.getByTestId('cluster-needs-credentials');
const strip = (page: Page) => page.getByTestId('summary-strip');
const streamState = (page: Page) => page.getByTestId('stream-state');

async function open(page: Page, base: string, cluster: string): Promise<void> {
  await page.goto(`${base}#/c/${cluster}/grid`);
}

async function fillClusterForm(page: Page, user: string, pass: string): Promise<void> {
  await form(page).getByLabel('Cluster username', { exact: true }).fill(user);
  await form(page).getByLabel('Cluster password', { exact: true }).fill(pass);
}

async function signInToCluster(page: Page, user: string, pass: string): Promise<void> {
  await fillClusterForm(page, user, pass);
  await form(page).getByRole('button', { name: 'Sign in to cluster', exact: true }).click();
}

/** The cluster's data is on screen: the summary strip counts the mock's indices. */
async function expectData(page: Page): Promise<void> {
  await expect(strip(page)).toContainText(/\d[\d,]*\s+Indices/);
  const text = (await strip(page).innerText()).replace(/,/g, '');
  const m = /(\d+)\s+Indices/.exec(text);
  expect(Number(m?.[1] ?? 0), `indices in the summary strip: "${text}"`).toBeGreaterThanOrEqual(MIN_INDICES);
  await expect(form(page)).toHaveCount(0);
}

/** Neither the form nor any data of the cluster is shown. */
async function expectNoData(page: Page): Promise<void> {
  await expect(strip(page)).toHaveCount(0);
  await expect(page.getByRole('navigation', { name: 'Cluster sections' })).toHaveCount(0);
}

async function appLogin(page: Page, user = A_USER, pass = A_PASS): Promise<void> {
  await page.getByLabel('Username', { exact: true }).fill(user);
  await page.getByLabel('Password', { exact: true }).fill(pass);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
}

/** The tab id header of the page's browser tab: the cookie of a tab is only used for requests that carry it. */
const tabHeaders = async (page: Page) => ({ 'X-Aperio-Tab': (await page.evaluate(() => sessionStorage.getItem('ap.tab.id'))) ?? '' });

const clusterCookies = async (ctx: BrowserContext) => (await ctx.cookies()).filter((c) => c.name.startsWith('ap_t_'));

/** Connect form (typed URL): fills the URL, picks the mode by its visible label, presses Connect. */
type Mode = 'none' | 'basic' | 'login';
const MODE_LABEL: Record<Mode, string> = {
  none: 'No authentication (Elasticsearch without security)',
  basic: 'Username and password (an account of that cluster)',
  login: 'Same as the application login',
};
const radio = (page: Page, mode: Mode): Locator =>
  page.getByTestId('connect-auth-mode').getByRole('radio', { name: MODE_LABEL[mode], exact: true });

async function connectTyped(page: Page, url: string, mode: Mode): Promise<void> {
  await page.getByLabel('Elasticsearch URL', { exact: true }).fill(url);
  await radio(page, mode).check();
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
}

// ---------------------------------------------------------------- server 1: no application login

test.describe('server without an application login (--auth none)', () => {
  test.use({ baseURL: NOLOGIN });

  test('1. no login screen anywhere; Connect lists the clusters with their badges; open-c opens with no prompt', async ({ page }) => {
    const loginLike = (url: string) => /#\/login/.test(url);
    await page.goto('./');
    // The bare address shows the Connect screen (it is the default route), never a login.
    await expect(page.getByRole('heading', { name: 'Predefined clusters' })).toBeVisible();
    expect(loginLike(page.url())).toBe(false);

    // The four predefined clusters, each with the badge of its mode.
    for (const [id, text] of [
      ['basic-a', 'account'],
      ['basic-b', 'account'],
      ['open-c', 'no auth'],
      ['wrong-none', 'no auth'],
    ] as const) {
      await expect(page.getByTestId(`cluster-auth-badge-${id}`)).toHaveText(text);
    }
    await expect(page.getByTestId('cluster-auth-badge-basic-a')).toHaveAttribute('title', 'Asks for an account of this cluster');
    await expect(page.getByTestId('cluster-auth-badge-open-c')).toHaveAttribute('title', /without security/);

    // No application login: no user menu, no application sign-out, no login form, and the API says so.
    await expect(page.getByRole('button', { name: 'Sign out', exact: true })).toHaveCount(0);
    await expect(page.getByLabel('Username', { exact: true })).toHaveCount(0);
    const me = await page.request.get('./api/auth/me');
    expect(me.status()).toBe(200);
    expect(await me.json()).toMatchObject({ username: null, login_required: false });
    expect((await page.request.post('./api/auth/login', { data: { username: 'x', password: 'y' }, headers: { 'x-requested-with': 'aperio' } })).status()).toBe(404);

    // The Authentication fieldset of the manual form: no "Same as the application login" without one, "basic" preselected.
    const fieldset = page.getByTestId('connect-auth-mode');
    await expect(fieldset.getByRole('radio')).toHaveCount(2);
    await expect(radio(page, 'login')).toHaveCount(0);
    await expect(radio(page, 'basic')).toBeChecked();
    await expect(radio(page, 'none')).not.toBeChecked();
    await page.screenshot({ path: 'e2e/screenshots/cluster-auth-connect.png', fullPage: true });

    // open-c: straight to data, no form, no cluster sign-out (nothing to sign out of).
    await page.locator('button.card', { hasText: 'open-c' }).click();
    await expect(page).toHaveURL(/#\/c\/open-c\/grid/);
    await expectData(page);
    await expect(signOutButton(page)).toHaveCount(0);
    expect(await clusterCookies(page.context())).toHaveLength(0);

    // Visiting any other route never leads to a login screen, and a reload keeps it that way.
    await page.goto('./#/c/open-c/indices');
    await page.reload();
    await expectData(page);
    expect(loginLike(page.url())).toBe(false);
  });

  test('2. basic-a: form first; wrong password; right password shows data; reload keeps it; sign-out returns to the form', async ({ page }) => {
    await open(page, './', 'basic-a');
    await expect(form(page)).toBeVisible();
    await expect(form(page).getByRole('heading')).toContainText('Basic A');
    await expectNoData(page);
    await expect(signOutButton(page)).toHaveCount(0);
    // No data call was made before the sign-in: the cluster is not asked for anything.
    await expect(form(page).getByRole('button', { name: 'Sign in to cluster', exact: true })).toBeDisabled();

    // Wrong password: the alert, the user name is kept, the password is cleared, still no data.
    await signInToCluster(page, A_USER, 'definitely-wrong');
    await expect(formError(page)).toHaveText(WRONG_TEXT);
    await expect(formError(page)).toHaveAttribute('role', 'alert');
    await expect(form(page).getByLabel('Cluster username', { exact: true })).toHaveValue(A_USER);
    await expect(form(page).getByLabel('Cluster password', { exact: true })).toHaveValue('');
    await expectNoData(page);
    await page.screenshot({ path: 'e2e/screenshots/cluster-auth-signin-error.png' });

    // Right password: data, and the sign-out button.
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await expect(signOutButton(page)).toBeVisible();
    await expect(signOutButton(page)).toHaveText('Sign out of cluster');
    await expect(page.getByRole('navigation', { name: 'Cluster sections' })).toBeVisible();

    // The icon is decorative (the accessible name is unchanged), and the top bar passes axe in both themes.
    await expect(signOutButton(page).locator('svg')).toHaveAttribute('aria-hidden', 'true');
    await expect(signOutButton(page)).toHaveAccessibleName(/^Sign out of cluster /);
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      const axe = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).include('header.topbar').analyze();
      expect(axe.violations.map((v) => `${scheme}: ${v.id} (${v.impact})`)).toEqual([]);
    }
    await page.emulateMedia({ colorScheme: null });

    // One HttpOnly cookie for this browser tab (bound to one cluster inside); the password is nowhere JavaScript can see it.
    const cookies = await clusterCookies(page.context());
    expect(cookies).toHaveLength(1);
    expect(cookies[0]).toMatchObject({ httpOnly: true, sameSite: 'Strict' });
    expect(cookies[0]!.path).toMatch(/\/api\/$/);
    expect(await page.evaluate(() => document.cookie)).not.toContain('ap_t_');
    const stored = await page.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
    expect(stored).not.toContain(A_PASS);

    // Sign out: back to the form with an empty password, and the cookie is gone for good.
    await signOutButton(page).click();
    await expect(form(page)).toBeVisible();
    await expectNoData(page);
    await expect(signOutButton(page)).toHaveCount(0);
    await expect(form(page).getByLabel('Cluster password', { exact: true })).toHaveValue('');
    expect(await clusterCookies(page.context())).toHaveLength(0);
    await page.reload();
    await expect(form(page)).toBeVisible();
    const api = await page.request.get('./api/c/basic-a/summary');
    expect(api.status()).toBe(401);
  });

  test('2b. a page reload keeps the cluster session (the cookie is still valid): no form after it', async ({ page }) => {
    await open(page, './', 'basic-a');
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    expect(await clusterCookies(page.context())).toHaveLength(1);

    await page.reload();
    // The cookie is still there and the cluster answers with it ...
    expect(await clusterCookies(page.context())).toHaveLength(1);
    expect((await page.request.get('./api/c/basic-a/summary', { headers: await tabHeaders(page) })).status()).toBe(200);
    // ... so the user must not be asked again.
    await expectData(page);
    await expect(form(page)).toHaveCount(0);

    // The same for a fresh navigation to the cluster from the Connect screen (a full page load).
    await page.goto('./');
    await page.locator('button.card', { hasText: 'basic-a' }).click();
    await expectData(page);
    await expect(form(page)).toHaveCount(0);
  });

  test('2c. no data call goes to a basic cluster before the sign-in (the form comes first)', async ({ page }) => {
    const seen: string[] = [];
    page.on('response', (r) => {
      if (/\/api\/c\/basic-a\//.test(r.url())) seen.push(`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`);
    });
    await open(page, './', 'basic-a');
    await expect(form(page)).toBeVisible();
    await page.waitForTimeout(1500);
    // The only call is the entry check `GET /session` (it never touches Elasticsearch): no summary, overview,
    // allocation or event stream request goes out before the sign-in.
    expect(seen, 'calls to basic-a before any sign-in').toEqual(['401 GET /api/c/basic-a/session']);
  });

  test('2d. the browser drops the cluster cookie: the sign-in is accepted, the next call is 401, and one clear hint appears', async ({ page }) => {
    // Simulates a Secure cookie that a plain-http page never sends back: the check right after a
    // sign-in answers 401 cluster_unauthenticated although the POST was accepted.
    let posted = false;
    let checks = 0;
    await page.route('**/api/c/basic-a/session', async (route) => {
      const method = route.request().method();
      if (method === 'POST') {
        posted = true;
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ username: A_USER }) });
      } else if (method === 'GET' && posted) {
        checks++;
        await route.fulfill({
          status: 401,
          contentType: 'application/json',
          body: JSON.stringify({ error: { kind: 'cluster_unauthenticated', message: 'Sign in to this cluster' } }),
        });
      } else await route.fallback();
    });
    await open(page, './', 'basic-a');
    await signInToCluster(page, A_USER, A_PASS);
    await expect(formError(page)).toContainText('The browser did not keep the sign-in cookie');
    await expect(formError(page)).toContainText('http://localhost');
    await expect(formError(page)).toContainText('GETTING-STARTED.md');
    await expect(formError(page)).toHaveAttribute('data-kind', 'cookie');
    await expect(form(page)).toBeVisible();
    await page.waitForTimeout(1200);
    expect(checks, 'one check per sign-in, no loop').toBe(1);
  });

  test('3. isolation: the cluster credentials of one cluster do not open another, and sign-outs are independent', async ({ page }) => {
    await open(page, './', 'basic-a');
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);

    // basic-b is a different cluster: it asks for ITS credentials, elastic/changeme is rejected there.
    await open(page, './', 'basic-b');
    await expect(form(page)).toBeVisible();
    await expect(form(page).getByRole('heading')).toContainText('Basic B');
    await expectNoData(page);
    await signInToCluster(page, A_USER, A_PASS);
    await expect(formError(page)).toHaveText(WRONG_TEXT);
    await expectNoData(page);
    await signInToCluster(page, B_USER, B_PASS);
    await expectData(page);

    // One cookie per browser tab: signing in to basic-b replaced the one of basic-a in this tab.
    const cookies = await clusterCookies(page.context());
    expect(cookies).toHaveLength(1);
    expect(cookies[0]!.path).toMatch(/\/api\/$/);
    await open(page, './', 'basic-a');
    await expect(form(page)).toBeVisible();
    await expectNoData(page);

    // Another browser tab has its own cookie: signing in to basic-a there leaves this tab alone.
    const other = await page.context().newPage();
    await open(other, './', 'basic-a');
    await expect(form(other)).toBeVisible();
    await signInToCluster(other, A_USER, A_PASS);
    await expectData(other);
    const both = await clusterCookies(page.context());
    expect(both).toHaveLength(2);
    expect(new Set(both.map((c) => c.name)).size).toBe(2);

    // Sign out in the other tab: this tab keeps its sign-in to basic-b (also after a reload) ...
    await signOutButton(other).click();
    await expect(form(other)).toBeVisible();
    expect(await clusterCookies(page.context())).toHaveLength(1);
    await open(page, './', 'basic-b');
    await page.reload();
    await expectData(page);
    // ... and it asks again for the cluster the tab does not hold.
    await open(page, './', 'basic-a');
    await expect(form(page)).toBeVisible();
    await other.close();
  });

  test('4. a cluster in mode none that answers 401 shows the needs-credentials view and no form', async ({ page }) => {
    await open(page, './', 'wrong-none');
    await expect(needsCredentials(page)).toBeVisible();
    await expect(needsCredentials(page)).toContainText('requires credentials');
    await expect(needsCredentials(page)).toContainText('"no authentication"');
    // A predefined cluster: tell the user to fix the server config; there is no form and no "connect with an account" button.
    await expect(needsCredentials(page)).toContainText('auth');
    await expect(form(page)).toHaveCount(0);
    await expect(page.getByLabel('Cluster username', { exact: true })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Connect with an account', exact: true })).toHaveCount(0);
    await expect(needsCredentials(page).getByRole('link', { name: 'Choose another cluster' })).toBeVisible();
    await expectNoData(page);
    await expect(signOutButton(page)).toHaveCount(0);
    await page.screenshot({ path: 'e2e/screenshots/cluster-auth-needs-credentials-predefined.png' });

    // A reload does not change that (nothing signs in by itself).
    await page.reload();
    await expect(needsCredentials(page)).toBeVisible();
    await expect(form(page)).toHaveCount(0);
  });

  test('5. typed URL: mode none on an open cluster, mode basic with the form, mode none on a secured cluster', async ({ page }) => {
    await page.goto('./');
    await expect(page.getByRole('heading', { name: 'Connect to a URL' })).toBeVisible();

    // (a) Mock C is open: mode none works and goes to data.
    await connectTyped(page, MOCK_C!, 'none');
    await expect(page).toHaveURL(/#\/c\/m\.[^/]+\/grid/);
    await expectData(page);
    await expect(form(page)).toHaveCount(0);
    await expect(needsCredentials(page)).toHaveCount(0);

    // (b) Mock A with mode basic: the form first, then data with elastic / changeme.
    await page.goto('./#/connect');
    await connectTyped(page, MOCK_A!, 'basic');
    await expect(page).toHaveURL(/#\/c\/m\.[^/]+\/grid/);
    await expect(form(page)).toBeVisible();
    await expectNoData(page);
    await signInToCluster(page, A_USER, 'nope-nope');
    await expect(formError(page)).toHaveText(WRONG_TEXT);
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await expect(signOutButton(page)).toBeVisible();
    // Sign out again: the cluster cookie of this token is valid until then, and an entry with a valid cookie
    // goes straight to the data (5b), so the form below needs a signed-out token.
    await signOutButton(page).click();
    await expect(form(page)).toBeVisible();

    // (c) Mock A with mode none: needs-credentials, with the button that leads back to the form.
    await page.goto('./#/connect');
    await connectTyped(page, MOCK_A!, 'none');
    await expect(page).toHaveURL(/#\/c\/m\.[^/]+\/grid/);
    await expect(needsCredentials(page)).toBeVisible();
    await expect(form(page)).toHaveCount(0);
    await page.screenshot({ path: 'e2e/screenshots/cluster-auth-needs-credentials.png' });
    await needsCredentials(page).getByRole('button', { name: 'Connect with an account', exact: true }).click();
    await expect(page).toHaveURL(/#\/connect/);
    await expect(page.getByLabel('Elasticsearch URL', { exact: true })).toHaveValue(MOCK_A!);
    await expect(radio(page, 'basic')).toBeChecked();
    await expect(radio(page, 'none')).not.toBeChecked();
    // ... and pressing Connect now gives the form (the mode is basic), where the account works.
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(form(page)).toBeVisible();
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
  });

  test('5b. typed URL, mode basic: a reload keeps the session (the token in the address and the cluster cookie)', async ({ page }) => {
    await page.goto('./');
    await connectTyped(page, MOCK_A!, 'basic');
    await expect(form(page)).toBeVisible();
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await page.reload();
    await expectData(page);
    await expect(form(page)).toHaveCount(0);
    await expect(signOutButton(page)).toBeVisible();
    await signOutButton(page).click();
    await expect(form(page)).toBeVisible();
    await page.reload();
    await expect(form(page)).toBeVisible();
  });

  test('5c. typed URL behind ReadonlyREST (no _security API): the default check fails, "GET /" signs in; the select shows for mode basic only', async ({ page }) => {
    const check = page.getByTestId('connect-auth-check');
    await page.goto('./');
    await page.getByLabel('Elasticsearch URL', { exact: true }).fill(MOCK_D!);
    await radio(page, 'basic').check();
    await expect(check).toBeVisible();
    await radio(page, 'none').check();
    await expect(check).toHaveCount(0);
    await radio(page, 'basic').check();

    // Default check: the cluster has no _security API, so the sign-in cannot succeed.
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(form(page)).toBeVisible();
    await signInToCluster(page, A_USER, A_PASS);
    await expect(formError(page)).toBeVisible();
    await expectNoData(page);

    // "GET /": the same account signs in.
    await page.goto('./#/connect');
    await page.getByLabel('Elasticsearch URL', { exact: true }).fill(MOCK_D!);
    await radio(page, 'basic').check();
    await check.selectOption('root');
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(form(page)).toBeVisible();
    await signInToCluster(page, A_USER, 'nope-nope');
    await expect(formError(page)).toHaveText(WRONG_TEXT);
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await page.reload();
    await expectData(page);

    // The "Account check" choice is remembered with the Connect form (this browser, all typed URLs).
    await page.goto('./#/connect');
    await radio(page, 'basic').check();
    await expect(check).toHaveValue('root');
    await page.reload();
    await radio(page, 'basic').check();
    await expect(check).toHaveValue('root');
    await check.selectOption('authenticate');
    await page.getByLabel('Elasticsearch URL', { exact: true }).fill(MOCK_D!);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(form(page)).toBeVisible();
    await page.goto('./#/connect');
    await radio(page, 'basic').check();
    await expect(check).toHaveValue('authenticate');
  });

  test('7. the event stream of a basic cluster runs after the sign-in and stops after the sign-out', async ({ page }) => {
    const eventRequests: string[] = [];
    page.on('request', (r) => {
      if (/\/api\/c\/basic-a\/events/.test(r.url())) eventRequests.push(r.url());
    });
    await page.addInitScript(() => localStorage.setItem('ap.refreshMs', '5000'));

    await open(page, './', 'basic-a');
    await expect(form(page)).toBeVisible();
    await page.waitForTimeout(1500);
    await expect(streamState(page)).not.toHaveAttribute('data-state', 'live');
    eventRequests.length = 0; // (2c covers the calls that go out before the form shows)

    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await page.goto('./#/c/basic-a/events');
    await expect(streamState(page)).toHaveAttribute('data-state', 'live');
    expect(eventRequests.length).toBeGreaterThanOrEqual(1);

    // The stream carries real changes of mock A: delete an index there and see the event.
    const auth = `Basic ${Buffer.from(`${A_USER}:${A_PASS}`).toString('base64')}`;
    const rows = (await (await fetch(`${MOCK_A}/_cat/indices?format=json&h=index,status`, { headers: { authorization: auth } })).json()) as Array<{
      index: string;
      status: string;
    }>;
    const victim = rows.find((r) => r.status === 'open' && !r.index.startsWith('.'))!.index;
    expect((await fetch(`${MOCK_A}/${victim}`, { method: 'DELETE', headers: { authorization: auth } })).ok).toBe(true);
    await expect(page.getByRole('listitem').filter({ hasText: `Index ${victim} was deleted` })).toBeVisible({ timeout: 15_000 });

    // Sign out: the form shows, the stream is not live any more and does not come back by itself.
    await signOutButton(page).click();
    await expect(form(page)).toBeVisible();
    await expect(streamState(page)).not.toHaveAttribute('data-state', 'live');
    const after = eventRequests.length;
    await page.waitForTimeout(4000);
    await expect(streamState(page)).not.toHaveAttribute('data-state', 'live');
    expect(eventRequests.length, 'event stream requests after the sign-out').toBe(after);
    expect((await page.request.get('./api/c/basic-a/events', { failOnStatusCode: false })).status()).toBe(401);

    // Signing in again brings the stream back.
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await page.goto('./#/c/basic-a/events');
    await expect(streamState(page)).toHaveAttribute('data-state', 'live');
  });

  test('8. the API itself: a basic cluster without its cookie is 401 cluster_unauthenticated, an unknown cluster is not leaked, a none cluster is open', async ({ page }) => {
    const unauth = await page.request.get('./api/c/basic-a/summary', { failOnStatusCode: false });
    expect(unauth.status()).toBe(401);
    const body = (await unauth.json()) as { error: { kind?: string; es?: unknown } };
    expect(JSON.stringify(body)).toContain('cluster_unauthenticated');
    expect(JSON.stringify(body)).not.toContain('changeme');
    expect((await page.request.get('./api/c/open-c/summary')).status()).toBe(200);
    // The listing carries the mode, never a secret and never a sign-in state (the cookie is not visible to it).
    const list = (await (await page.request.get('./api/clusters')).json()) as { clusters: Array<{ id: string; auth: string }>; login_required: boolean };
    expect(list.login_required).toBe(false);
    const byId = Object.fromEntries(list.clusters.map((c) => [c.id, c]));
    expect(byId['basic-a']).toMatchObject({ auth: 'basic' });
    expect(byId['basic-a']).not.toHaveProperty('signed_in');
    expect(byId['open-c']).toMatchObject({ auth: 'none' });
    expect(byId['wrong-none']).toMatchObject({ auth: 'none' });
  });

  test('8b. GET /api/c/<id>/session: 401 cluster_unauthenticated without the cookie, 200 with it (the browser sends it), 400 for a none cluster, 404 for an unknown one', async ({ page }) => {
    const kindOf = async (r: { text(): Promise<string> }) => (JSON.parse(await r.text()) as { error: { kind: string } }).error.kind;

    // A none cluster has no credentials of its own: 400 bad_request. An unknown cluster: 404.
    const none = await page.request.get('./api/c/open-c/session', { failOnStatusCode: false });
    expect(none.status()).toBe(400);
    expect(await kindOf(none)).toBe('bad_request');
    const gone = await page.request.get('./api/c/no-such-cluster/session', { failOnStatusCode: false });
    expect(gone.status()).toBe(404);

    // A basic cluster without its cookie: 401 cluster_unauthenticated (no Elasticsearch involved).
    for (const id of ['basic-a', 'basic-b']) {
      const r = await page.request.get(`./api/c/${id}/session`, { failOnStatusCode: false });
      expect(r.status(), id).toBe(401);
      expect(await kindOf(r), id).toBe('cluster_unauthenticated');
    }

    // Sign in through the UI, then ask from inside the page: the HttpOnly cookie reaches the session route of
    // that cluster (and only of that one).
    await open(page, './', 'basic-a');
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    const tab = (await tabHeaders(page))['X-Aperio-Tab'];
    const inPage = (id: string) =>
      page.evaluate(async ([path, tab]) => {
        const r = await fetch(path, { credentials: 'same-origin', headers: { 'X-Aperio-Tab': tab } });
        return { status: r.status, body: (await r.text()) as string };
      }, [`api/c/${id}/session`, tab] as const);
    const a = await inPage('basic-a');
    expect(a.status).toBe(200);
    expect(JSON.parse(a.body)).toEqual({ username: A_USER });
    expect((await inPage('basic-b')).status).toBe(401);
    // The same through the test's request context, which shares the browser's cookie jar (the tab id header selects the cookie).
    const headers = await tabHeaders(page);
    expect((await page.request.get('./api/c/basic-a/session', { headers })).status()).toBe(200);
    expect((await page.request.get('./api/c/basic-b/session', { headers, failOnStatusCode: false })).status()).toBe(401);

    // The listing has no sign-in state at all.
    const list = (await (await page.request.get('./api/clusters')).json()) as { clusters: Array<Record<string, unknown>> };
    for (const c of list.clusters) expect(c).not.toHaveProperty('signed_in');

    // After the cluster sign-out the cookie is gone and the session route answers 401 again.
    await signOutButton(page).click();
    await expect(form(page)).toBeVisible();
    expect((await inPage('basic-a')).status).toBe(401);
  });
});

// ---------------------------------------------------------------- server 2: an application login

test.describe('server with an application login (--dev-auth)', () => {
  test.use({ baseURL: APP });

  test('6. the application login comes first; dbl-basic then asks for the cluster credentials, login-a does not; application sign-out works', async ({ page }) => {
    // An unauthenticated visit to a cluster route lands on the APPLICATION login, not on a cluster form
    // (6c checks that the user comes back to that cluster after the login).
    await open(page, './', 'dbl-basic');
    await expect(page).toHaveURL(/#\/login/);
    await expect(page.getByLabel('Username', { exact: true })).toBeVisible();
    await expect(page.getByLabel('Password', { exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Sign in', exact: true })).toBeVisible();
    await expect(form(page)).toHaveCount(0);
    await expect(page.getByLabel('Cluster username', { exact: true })).toHaveCount(0);

    // The login gates the API, whatever the cluster's mode and whether or not it exists: 401 "unauthorized", nothing about clusters.
    for (const c of ['dbl-basic', 'login-a', 'no-such-cluster']) {
      const r = await page.request.get(`./api/c/${c}/summary`, { failOnStatusCode: false });
      expect(r.status(), c).toBe(401);
      expect(await r.text(), c).toContain('unauthorized');
    }
    expect((await page.request.get('./api/clusters', { failOnStatusCode: false })).status()).toBe(401);

    // Application sign-in (dev-auth accepts anything), from the Connect screen's login.
    await page.goto('./#/connect');
    await expect(page).toHaveURL(/#\/login/);
    await appLogin(page);
    await expect(page).toHaveURL(/#\/connect/);
    await expect(page.getByRole('button', { name: 'Sign out', exact: true })).toBeVisible();

    // Connect: badges, and the manual form now offers "Same as the application login" and preselects it.
    await page.goto('./#/connect');
    await expect(page.getByTestId('cluster-auth-badge-dbl-basic')).toHaveText('account');
    await expect(page.getByTestId('cluster-auth-badge-login-a')).toHaveText('login');
    await expect(page.getByTestId('connect-auth-mode').getByRole('radio')).toHaveCount(3);
    await expect(radio(page, 'login')).toBeChecked();

    // dbl-basic: a SECOND sign-in, for the cluster.
    await open(page, './', 'dbl-basic');
    await expect(form(page)).toBeVisible();
    await expectNoData(page);
    await signInToCluster(page, A_USER, 'wrong-wrong');
    await expect(formError(page)).toHaveText(WRONG_TEXT);
    await expect(page).not.toHaveURL(/#\/login/); // a wrong cluster password never throws the user to the application login
    await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0);
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await expect(signOutButton(page)).toBeVisible();
    // Both sign-outs exist and are different buttons.
    await expect(page.getByRole('button', { name: 'Sign out', exact: true })).toBeVisible();

    // login-a (mode login): the application login is forwarded, no second prompt, no cluster sign-out.
    await open(page, './', 'login-a');
    await expectData(page);
    await expect(form(page)).toHaveCount(0);
    await expect(signOutButton(page)).toHaveCount(0);

    // Sign out of the cluster only: dbl-basic asks again, the application session stays, login-a still opens.
    await open(page, './', 'dbl-basic');
    await signOutButton(page).click();
    await expect(form(page)).toBeVisible();
    await expect(page).not.toHaveURL(/#\/login/);
    await open(page, './', 'login-a');
    await expectData(page);

    // Application sign-out: back to the login, the API is gated again.
    await page.getByRole('button', { name: 'Sign out', exact: true }).click();
    await expect(page).toHaveURL(/#\/login/);
    await expect(page.getByRole('button', { name: 'Sign in', exact: true })).toBeVisible();
    expect((await page.request.get('./api/c/login-a/summary', { failOnStatusCode: false })).status()).toBe(401);
    await open(page, './', 'login-a');
    await expect(page).toHaveURL(/#\/login/);
    await expect(strip(page)).toHaveCount(0);
  });

  test('6c. a deep link to a basic cluster: application login first, then back on that cluster, asking for its credentials', async ({ page }) => {
    await open(page, './', 'dbl-basic');
    await expect(page).toHaveURL(/#\/login\?next=/);
    await appLogin(page);
    // The application session is valid now: the user must land on the cluster he asked for, at its sign-in form,
    // and must not be sent to the application login again.
    await expect(form(page)).toBeVisible();
    await expect(page).toHaveURL(/#\/c\/dbl-basic\/grid/);
    await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0);
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
  });

  test('6d. a deep link to a login-mode cluster: application login, then straight to its data', async ({ page }) => {
    await open(page, './', 'login-a');
    await expect(page).toHaveURL(/#\/login\?next=/);
    await appLogin(page);
    await expect(page).toHaveURL(/#\/c\/login-a\/grid/);
    await expectData(page);
    await expect(form(page)).toHaveCount(0);
  });

  test('6b. login mode forwards the application login (Elasticsearch rejects an unknown account, shown as an error, never the cluster form); a basic cluster takes its own account; typed URL with mode login works', async ({ page }) => {
    await page.goto('./#/connect');
    await expect(page).toHaveURL(/#\/login/);
    // An application account the mock does not know: login-a fails on Elasticsearch's side, dbl-basic still takes its own account.
    await appLogin(page, 'nobody', 'nothing');
    await expect(page).toHaveURL(/#\/connect/);

    await page.locator('button.card', { hasText: 'dbl-basic' }).click();
    await expect(form(page)).toBeVisible();
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);

    await page.goto('./#/connect');
    await page.locator('button.card', { hasText: 'login-a' }).click();
    await expect(page.getByText('Elasticsearch rejected your credentials').first()).toBeVisible();
    await expect(page).toHaveURL(/#\/c\/login-a\//); // not thrown to the application login for it
    await expect(form(page)).toHaveCount(0);
    await expect(needsCredentials(page)).toHaveCount(0);

    // Typed URL, mode login, with an application account the mock knows: works.
    await page.goto('./#/connect');
    await page.getByRole('button', { name: 'Sign out', exact: true }).click();
    await expect(page).toHaveURL(/#\/login/);
    await appLogin(page);
    await expect(page).not.toHaveURL(/#\/login/);
    await page.goto('./#/connect');
    await connectTyped(page, MOCK_A!, 'login');
    await expect(page).toHaveURL(/#\/c\/m\.[^/]+\/grid/);
    await expectData(page);
    await expect(form(page)).toHaveCount(0);
    await expect(signOutButton(page)).toHaveCount(0);
  });
});

// ---------------------------------------------------------------- server 3: application login, public cluster list

test.describe('server with an application login and a public cluster list (the default)', () => {
  test.use({ baseURL: PUBLIC });

  test('7. the cluster picker is the first screen; names are public, URLs are not; the manual form waits for the sign-in', async ({ page }) => {
    await page.goto('./');
    await expect(page.locator('button.card', { hasText: 'Public basic' })).toBeVisible();
    await expect(page).not.toHaveURL(/#\/login/);
    await expect(page.locator('button.card', { hasText: 'Public open' })).toBeVisible();
    await expect(page.locator('button.card', { hasText: 'Public login' })).toBeVisible();
    await expect(page.getByTestId('cluster-auth-badge-pub-basic')).toHaveText('account');
    await expect(page.getByTestId('cluster-auth-badge-pub-open')).toHaveText('no auth');
    await expect(page.getByTestId('cluster-auth-badge-pub-login')).toHaveText('login');
    await expect(page.getByTestId('app-signin')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Sign out', exact: true })).toHaveCount(0);
    await expect(page.getByTestId('connect-signin-note')).toBeVisible();
    await expect(page.getByLabel('Elasticsearch URL', { exact: true })).toHaveCount(0);

    // The API: the list is open (no URL in it), a login cluster and the typed address are not.
    const list = await page.request.get('./api/clusters');
    expect(list.status()).toBe(200);
    expect(await list.text()).not.toContain('127.0.0.1');
    expect((await page.request.get('./api/c/pub-login/summary', { failOnStatusCode: false })).status()).toBe(401);
    expect((await page.request.get('./api/c/pub-basic/summary', { failOnStatusCode: false })).status()).toBe(401);
    expect((await page.request.get('./api/c/pub-open/summary')).status()).toBe(200);
    const connect = await page.request.post('./api/connect', {
      data: { url: MOCK_C },
      headers: { 'x-requested-with': 'aperio' },
      failOnStatusCode: false,
    });
    expect(connect.status()).toBe(401);
  });

  test('7b. a none cluster and a basic cluster are used without the application login', async ({ page }) => {
    await page.goto('./#/connect');
    await page.locator('button.card', { hasText: 'Public open' }).click();
    await expect(page).toHaveURL(/#\/c\/pub-open\//);
    await expectData(page);

    await page.goto('./#/connect');
    await page.locator('button.card', { hasText: 'Public basic' }).click();
    await expect(form(page)).toBeVisible();
    await expectNoData(page);
    await signInToCluster(page, A_USER, 'wrong-wrong');
    await expect(formError(page)).toHaveText(WRONG_TEXT);
    await expect(page).not.toHaveURL(/#\/login/);
    await signInToCluster(page, A_USER, A_PASS);
    await expectData(page);
    await expect(page).not.toHaveURL(/#\/login/);
    // A reload keeps the cluster session (its own cookie), still without the application login.
    await page.reload();
    await expectData(page);
  });

  test('7c. a login cluster sends the visitor to the application login and back; the sign-out returns to the picker', async ({ page }) => {
    await page.goto('./#/connect');
    await page.locator('button.card', { hasText: 'Public login' }).click();
    await expect(page).toHaveURL(/#\/login\?next=/);
    await expect(page.getByTestId('login-back')).toBeVisible();
    await appLogin(page);
    await expect(page).toHaveURL(/#\/c\/pub-login\//);
    await expectData(page);
    await expect(page.getByTestId('app-signin')).toHaveCount(0);

    // Signed in, the manual form is there; the sign-out lands on the picker, not on the login screen.
    await page.goto('./#/connect');
    await expect(page.getByLabel('Elasticsearch URL', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Sign out', exact: true }).click();
    await expect(page).toHaveURL(/#\/connect/);
    await expect(page.getByTestId('app-signin')).toBeVisible();
    expect((await page.request.get('./api/c/pub-login/summary', { failOnStatusCode: false })).status()).toBe(401);
  });

  test('7d. a direct link to a login cluster goes to the login screen first, the diagnostics page too', async ({ page }) => {
    await page.goto('./#/c/pub-login/grid');
    await expect(page).toHaveURL(/#\/login\?next=/);
    await page.goto('./#/diagnostics');
    await expect(page).toHaveURL(/#\/login/);
  });
});
