import { expect, test } from '@playwright/test';
import { CLUSTER, PASS, USER, login } from './helpers';

// An expired session is noticed when the tab comes back, before any data is refetched.
test('tab return with a gone session shows the login notice and returns to the same route', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/nodes`));
  await expect(page.getByTestId('summary-strip')).toContainText('Indices');

  // The server no longer knows the session: /api/auth/me answers 401 (the real expired-cookie shape).
  await page.route('**/api/auth/me', (route) =>
    route.fulfill({
      status: 401,
      contentType: 'application/json',
      body: JSON.stringify({ error: { kind: 'unauthorized', message: 'Not signed in or the session has expired.' } }),
    }),
  );
  const hide = (hidden: boolean) =>
    page.evaluate((h) => {
      Object.defineProperty(document, 'hidden', { configurable: true, get: () => h });
      document.dispatchEvent(new Event('visibilitychange'));
    }, hidden);
  await hide(true);
  await hide(false);

  await expect(page).toHaveURL(/#\/login\?next=/);
  await expect(page.getByRole('status')).toContainText('Your session ended while the tab was inactive');

  // Sign in again (the stub is lifted): back on the same tab.
  await page.unroute('**/api/auth/me');
  await page.getByLabel('Username').fill(USER);
  await page.getByLabel('Password').fill(PASS);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/nodes`));
});
