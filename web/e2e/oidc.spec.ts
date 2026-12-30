import { expect, test, type Page } from '@playwright/test';

// OpenID Connect sign-in against the mock identity provider (ap-mockidp). The application is
// opened on `localhost` and the provider is on `127.0.0.1`: two different sites, so the browser
// applies SameSite for real (the Strict session cookie must survive the redirect chain, the Lax
// flow cookie must come back with the provider's cross-site redirect).
const APP = process.env['APERIO_E2E_URL'] ?? '';
const IDP = process.env['APERIO_E2E_IDP'] ?? '';

test.skip(!APP || !IDP, 'needs APERIO_E2E_URL (http://localhost:...) and APERIO_E2E_IDP (http://127.0.0.1:...): run it through scripts/e2e.sh --only oidc');
test.describe.configure({ mode: 'serial' });

test.beforeAll(() => {
  expect(new URL(APP).hostname).toBe('localhost');
  expect(new URL(IDP).hostname).toBe('127.0.0.1');
});

test.beforeEach(async ({ request }) => {
  const r = await request.post(`${IDP}/__control`, { data: { fault: 'none' } });
  expect(r.status()).toBe(204);
});

async function cookies(page: Page) {
  return page.context().cookies();
}

test('the login page offers single sign-on only, then the redirect chain signs the user in', async ({ page }) => {
  await page.goto('./');
  await expect(page).toHaveURL(/#\/login/);
  const button = page.getByTestId('login-sso-button');
  await expect(button).toHaveText(/Sign in with Mock IdP/);
  await expect(page.getByLabel('Password')).toHaveCount(0);

  await button.click();
  // Back on the application (a different site than the provider), signed in as the provider's user.
  await expect(page.locator('.user')).toHaveText('alice');
  expect(new URL(page.url()).origin).toBe(new URL(APP).origin);
  await expect(page).not.toHaveURL(/#\/login/);

  const jar = await cookies(page);
  const session = jar.find((c) => c.name === 'ap_session');
  expect(session?.sameSite).toBe('Strict');
  expect(session?.httpOnly).toBe(true);
  // The flow cookie is spent and cleared by the callback.
  expect(jar.find((c) => c.name === 'ap_oidc')).toBeUndefined();
  // No token or secret is left in the page's storage.
  const stored = await page.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
  expect(stored).not.toMatch(/eyJ/);
});

test('the session survives a reload (the Strict cookie is sent on a top-level load of the app)', async ({ page }) => {
  await page.goto('./');
  await page.getByTestId('login-sso-button').click();
  await expect(page.locator('.user')).toHaveText('alice');
  await page.goto(`${APP}#/connect`);
  await page.reload();
  await expect(page.locator('.user')).toHaveText('alice');
});

test('the sign-in start sets a Lax, HttpOnly flow cookie and sends the browser to the provider with PKCE', async ({ request }) => {
  const r = await request.get(`${APP}api/auth/oidc/login`, { maxRedirects: 0 });
  expect([302, 303]).toContain(r.status());
  const setCookie = r.headersArray().filter((h) => h.name.toLowerCase() === 'set-cookie').map((h) => h.value);
  const flow = setCookie.find((c) => c.startsWith('ap_oidc='));
  expect(flow).toBeDefined();
  expect(flow).toMatch(/SameSite=Lax/i);
  expect(flow).toMatch(/HttpOnly/i);
  expect(flow).toMatch(/Max-Age=600/i);
  expect(flow).not.toMatch(/eyJ/);
  const location = new URL(r.headers()['location'] ?? '');
  expect(location.origin).toBe(IDP);
  expect(location.searchParams.get('code_challenge_method')).toBe('S256');
  expect(location.searchParams.get('code_challenge')).toBeTruthy();
  expect(location.searchParams.get('state')).toBeTruthy();
  expect(location.searchParams.get('nonce')).toBeTruthy();
  expect(location.searchParams.get('redirect_uri')).toBe(`${new URL(APP).origin}/api/auth/oidc/callback`);
});

test('a failure at the provider comes back as a stable error code with a message', async ({ page, request }) => {
  await request.post(`${IDP}/__control`, { data: { fault: 'expired' } });
  await page.goto('./');
  await page.getByTestId('login-sso-button').click();
  const err = page.getByTestId('login-sso-error');
  await expect(err).toBeVisible();
  await expect(err).toHaveAttribute('data-code', 'expired_token');
  await expect(err).toContainText('expired_token');
  expect((await cookies(page)).find((c) => c.name === 'ap_session')).toBeUndefined();

  await request.post(`${IDP}/__control`, { data: { fault: 'authorize_denied' } });
  await page.goto('./');
  await page.getByTestId('login-sso-button').click();
  await expect(page.getByTestId('login-sso-error')).toHaveAttribute('data-code', 'access_denied');
});

test('signing out ends the session at the application and at the provider', async ({ page, request }) => {
  await page.goto('./');
  await page.getByTestId('login-sso-button').click();
  await expect(page.locator('.user')).toHaveText('alice');
  const before = (await (await request.get(`${IDP}/__seen`)).json()) as { logout_requests: number };

  await page.getByRole('button', { name: 'Sign out' }).click();
  await expect(page.getByTestId('login-sso-button')).toBeVisible();
  expect(new URL(page.url()).origin).toBe(new URL(APP).origin);
  expect((await cookies(page)).find((c) => c.name === 'ap_session')).toBeUndefined();
  const after = (await (await request.get(`${IDP}/__seen`)).json()) as { logout_requests: number };
  expect(after.logout_requests).toBe(before.logout_requests + 1);
});
