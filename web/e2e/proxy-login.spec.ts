import { expect, test, type Page } from '@playwright/test';

/**
 * The application login behind a trusted reverse proxy (`[auth] provider = "proxy"`): the identity
 * comes from the headers of the proxy on every request, there is no login form and no session
 * cookie. The browser plays the proxy by sending the header itself, which the server accepts because
 * the test runs from 127.0.0.1 and `trusted_proxies = ["127.0.0.1"]`; the second server lists no
 * trusted proxy for the login headers, so the same header is stripped there.
 * `scripts/e2e.sh --only proxy-login` starts everything with fresh processes:
 *
 *   APERIO_E2E_URL            the server that trusts 127.0.0.1 (user_header X-Forwarded-User, logout_url set)
 *   APERIO_E2E_DISTRUSTED_URL a server whose trusted_proxies does not contain the peer (192.0.2.1 only)
 */
const URL = process.env['APERIO_E2E_URL'];
const DISTRUSTED = process.env['APERIO_E2E_DISTRUSTED_URL'];

test.skip(!URL || !DISTRUSTED, 'run through scripts/e2e.sh --only proxy-login (needs the APERIO_E2E_* variables)');

async function asUser(page: Page, user: string): Promise<void> {
  await page.context().setExtraHTTPHeaders({ 'X-Forwarded-User': user });
}

test('a trusted proxy header signs the user in without a form or a cookie', async ({ page }) => {
  await asUser(page, 'alice');
  await page.goto(`${URL}#/c/open/grid`);
  await expect(page.getByTestId('summary-strip')).toBeVisible();
  await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0);
  await expect(page.getByText('alice', { exact: true })).toBeVisible();
  const cookies = await page.context().cookies();
  expect(cookies.filter((c) => c.name === 'ap_session')).toHaveLength(0);

  const me = await page.request.get(`${URL}api/auth/me`);
  expect(await me.json()).toMatchObject({ username: 'alice', provider: 'proxy', logout_url: '/oauth2/sign_out' });
});

test('the identity follows the header of every request', async ({ page }) => {
  await asUser(page, 'alice');
  const first = await (await page.request.get(`${URL}api/auth/me`)).json();
  await asUser(page, 'bob');
  const second = await (await page.request.get(`${URL}api/auth/me`)).json();
  expect(first.username).toBe('alice');
  expect(second.username).toBe('bob');
});

test('without the header the page says that the proxy sent no identity', async ({ page }) => {
  await page.goto(URL!);
  await expect(page.getByTestId('login-proxy')).toBeVisible();
  await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0);
  const login = await page.request.post(`${URL}api/auth/login`, {
    headers: { 'X-Requested-With': 'aperio' },
    data: { username: 'alice', password: 'x' },
  });
  expect(login.status()).toBe(404);
});

test('a login header from a peer that is not trusted is ignored', async ({ page }) => {
  await asUser(page, 'mallory');
  await page.goto(DISTRUSTED!);
  await expect(page.getByTestId('login-proxy')).toBeVisible();
  const me = await page.request.get(`${DISTRUSTED}api/auth/me`);
  expect((await me.json()).username ?? null).toBeNull();
  const data = await page.request.get(`${DISTRUSTED}api/clusters`);
  expect(data.status()).toBe(401);
});

test('sign out leads to the logout address of the proxy', async ({ page }) => {
  await asUser(page, 'alice');
  await page.goto(`${URL}#/c/open/grid`);
  await expect(page.getByTestId('summary-strip')).toBeVisible();
  const [nav] = await Promise.all([
    page.waitForRequest((r) => r.url().endsWith('/oauth2/sign_out')),
    page.getByRole('button', { name: 'Sign out', exact: true }).click(),
  ]);
  expect(nav.url()).toBe(`${URL}oauth2/sign_out`);
});
