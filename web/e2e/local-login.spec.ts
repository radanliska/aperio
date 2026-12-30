import { expect, test, type Page } from '@playwright/test';

/**
 * The application login with local accounts (`[auth] provider = "local"`, Argon2id hashes in the
 * config file), driven through the real UI against a real ap-server and a small mock Elasticsearch.
 * `scripts/e2e.sh --only local-login` starts both with fresh processes and a hash made by
 * `ap-server hash-password`:
 *
 *   APERIO_E2E_URL           the server (cluster "open", auth = "none": local accounts hold no password to forward)
 *   APERIO_E2E_LOCAL_USER    the account of the config file
 *   APERIO_E2E_LOCAL_PASS    its password
 */
const URL = process.env['APERIO_E2E_URL'];
const USER = process.env['APERIO_E2E_LOCAL_USER'];
const PASS = process.env['APERIO_E2E_LOCAL_PASS'];

test.skip(!URL || !USER || !PASS, 'run through scripts/e2e.sh --only local-login (needs the APERIO_E2E_* variables)');

async function signIn(page: Page, user: string, pass: string): Promise<void> {
  await page.getByLabel('Username', { exact: true }).fill(user);
  await page.getByLabel('Password', { exact: true }).fill(pass);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
}

test('a wrong password and an unknown account get the same refusal', async ({ page }) => {
  await page.goto(URL!);
  await signIn(page, USER!, 'not-the-password');
  const wrong = await page.getByRole('alert').innerText();
  await expect(page.getByTestId('summary-strip')).toHaveCount(0);

  await page.getByLabel('Username', { exact: true }).fill('nobody-here');
  await page.getByLabel('Password', { exact: true }).fill('whatever');
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await expect(page.getByRole('alert')).toBeVisible();
  // No hint which of the two was wrong.
  expect(await page.getByRole('alert').innerText()).toBe(wrong);
});

test('signing in opens the cluster, signing out returns to the login form', async ({ page }) => {
  await page.goto(URL!);
  await signIn(page, USER!, PASS!);
  await expect(page.getByText(USER!, { exact: true })).toBeVisible();
  await page.goto(`${URL}#/c/open/grid`);
  await expect(page.getByTestId('summary-strip')).toBeVisible();

  const me = await page.request.get(`${URL}api/auth/me`);
  expect(me.status()).toBe(200);
  expect(await me.json()).toMatchObject({ username: USER, login_required: true });

  await page.getByRole('button', { name: 'Sign out', exact: true }).click();
  await expect(page.getByLabel('Username', { exact: true })).toBeVisible();
  await expect(page.getByTestId('summary-strip')).toHaveCount(0);
});

test('the session cookie carries no password and the cluster list offers no "same as the login" mode', async ({ page }) => {
  await page.goto(URL!);
  await signIn(page, USER!, PASS!);
  await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0);
  await page.goto(`${URL}#/connect`);
  const list = await page.request.get(`${URL}api/clusters`);
  expect((await list.json()).login_forwards_credentials).toBe(false);
  await expect(page.getByRole('radio', { name: /Same as the application login/ })).toHaveCount(0);
  const cookies = await page.context().cookies();
  const session = cookies.find((c) => c.name === 'ap_session');
  expect(session?.httpOnly).toBe(true);
  expect(session?.value ?? '').not.toContain(PASS!);
});
