import { expect, test } from '@playwright/test';

// OpenID Connect sign-in against a REAL Keycloak (docker/compose.oidc.yaml, realm `aperio`), through the
// real browser. The application is opened on `localhost:9110` and Keycloak is on `localhost:8180`: same
// host name but the cross-origin redirect chain is real. Run it with `scripts/e2e.sh --only oidc-keycloak`
// after `docker compose -f docker/compose.oidc.yaml up -d`.
const APP = process.env['APERIO_E2E_URL'] ?? '';
const KEYCLOAK = process.env['APERIO_E2E_KEYCLOAK'] ?? '';

test.skip(!APP || !KEYCLOAK, 'needs APERIO_E2E_URL and APERIO_E2E_KEYCLOAK: run it through scripts/e2e.sh --only oidc-keycloak');

async function signInAtKeycloak(page: import('@playwright/test').Page, user: string, password: string) {
  await expect(page).toHaveURL(new RegExp(`^${KEYCLOAK.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}/realms/aperio/`));
  await page.locator('#username').fill(user);
  await page.locator('#password').fill(password);
  await page.locator('#kc-login').click();
}

test('alice (group aperio-admins) signs in through Keycloak and the session cookie survives the redirects', async ({ page }) => {
  await page.goto('./#/login');
  await expect(page).toHaveURL(/#\/login/);
  const button = page.getByTestId('login-sso-button');
  await expect(button).toHaveText(/Sign in with Keycloak/);
  await button.click();
  await signInAtKeycloak(page, 'alice', 'secret');
  await expect(page.locator('.user')).toHaveText('alice');
  expect(new URL(page.url()).origin).toBe(new URL(APP).origin);

  const jar = await page.context().cookies();
  const session = jar.find((c) => c.name === 'ap_session');
  expect(session?.sameSite).toBe('Strict');
  expect(session?.httpOnly).toBe(true);
  expect(jar.find((c) => c.name === 'ap_oidc')).toBeUndefined();
  const stored = await page.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
  expect(stored).not.toMatch(/eyJ/);

  // A reload is a top-level load of the app: the Strict cookie must be sent.
  await page.reload();
  await expect(page.locator('.user')).toHaveText('alice');
});

test('signing out ends the session (Keycloak may ask to confirm the logout)', async ({ page }) => {
  await page.goto('./#/login');
  await page.getByTestId('login-sso-button').click();
  await signInAtKeycloak(page, 'alice', 'secret');
  await expect(page.locator('.user')).toHaveText('alice');

  await page.getByRole('button', { name: /sign out/i }).first().click();
  // Without an id_token_hint Keycloak 26 shows a confirmation page; accept it when it appears.
  const confirm = page.locator('#kc-logout');
  try {
    await confirm.waitFor({ state: 'visible', timeout: 5000 });
    await confirm.click();
  } catch {
    // The provider did not ask: fine.
  }
  await page.goto('./#/login');
  await expect(page).toHaveURL(/#\/login/);
  await expect(page.getByTestId('login-sso-button')).toBeVisible();
});

test('bob (not in aperio-admins) is refused with not_in_allowed_groups', async ({ page }) => {
  await page.goto('./#/login');
  await page.getByTestId('login-sso-button').click();
  await signInAtKeycloak(page, 'bob', 'secret');
  await expect(page).toHaveURL(/#\/login\?error=not_in_allowed_groups/);
  await expect(page.getByTestId('login-sso-button')).toBeVisible();
  await expect(page.locator('.user')).toHaveCount(0);
});

test('a wrong password stays at Keycloak and never reaches the application', async ({ page }) => {
  await page.goto('./#/login');
  await page.getByTestId('login-sso-button').click();
  await signInAtKeycloak(page, 'alice', 'not-the-password');
  await expect(page.locator('#input-error, .kc-feedback-text, #kc-error-message').first()).toBeVisible();
  expect(new URL(page.url()).origin).toBe(new URL(KEYCLOAK).origin);
});
