import { expect, test } from '@playwright/test';
import { PASS, USER } from './helpers';

// The sign-in form submits with fetch, so the browser would never offer to save the password: after a
// successful sign-in the app hands the account to the Credential Management API itself (Chromium).
test('a successful sign-in offers the account to the password manager', async ({ page }) => {
  await page.addInitScript(() => {
    const calls: Array<{ id: string; name: string; hasPassword: boolean }> = [];
    (window as unknown as { __stored: typeof calls }).__stored = calls;
    class FakePasswordCredential {
      constructor(public data: { id: string; password: string; name: string }) {}
    }
    (window as unknown as { PasswordCredential: unknown }).PasswordCredential = FakePasswordCredential;
    Object.defineProperty(navigator, 'credentials', {
      configurable: true,
      value: {
        store: async (c: FakePasswordCredential) => {
          calls.push({ id: c.data.id, name: c.data.name, hasPassword: c.data.password.length > 0 });
        },
      },
    });
  });
  const stored = () =>
    page.evaluate(() => (window as unknown as { __stored: Array<{ id: string; name: string; hasPassword: boolean }> }).__stored);

  await page.goto('./');
  await expect(page).toHaveURL(/#\/login/);
  await expect(page).toHaveTitle('Aperio');

  // Labels are tied to the fields and carry the autocomplete tokens password managers look for.
  await expect(page.locator('label[for="login-username"]')).toHaveText('Username');
  await expect(page.locator('#login-username')).toHaveAttribute('autocomplete', 'username');
  await expect(page.locator('#login-password')).toHaveAttribute('autocomplete', 'current-password');

  expect(await stored()).toEqual([]);

  await page.getByLabel('Username').fill(USER);
  await page.getByLabel('Password').fill(PASS);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).not.toHaveURL(/#\/login/);
  await expect.poll(stored).toEqual([{ id: USER, name: 'Aperio', hasPassword: true }]);
});
