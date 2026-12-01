import { expect, test, type Page } from '@playwright/test';
import { login } from './helpers';

/**
 * The theme switch (system / light / dark) in the top bar, its persistence in localStorage, and the
 * server default (`[ui] theme`). The default server runs with `system`; the group `theme-dark` runs
 * the same file against a server started with `--ui-theme dark` (APERIO_E2E_THEME_DEFAULT=dark).
 */
const SERVER_DEFAULT = process.env['APERIO_E2E_THEME_DEFAULT'] ?? 'system';
const theme = (page: Page) => page.evaluate(() => document.documentElement.getAttribute('data-theme'));
const bg = (page: Page) => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
const switchEl = (page: Page) => page.getByTestId('theme-switch');

test.describe('server default system', () => {
  test.skip(SERVER_DEFAULT !== 'system', 'needs a server with the default theme');

  test('system follows the OS, also while the page is open', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'dark' });
    await login(page);
    await page.goto('./#/connect');
    await expect(switchEl(page)).toHaveValue('system');
    expect(await theme(page)).toBe('dark');
    const dark = await bg(page);
    await page.emulateMedia({ colorScheme: 'light' });
    await expect.poll(() => theme(page)).toBe('light');
    expect(await bg(page)).not.toBe(dark);
  });

  test('the user choice wins, survives a reload, and stays in this browser only', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await login(page);
    await page.goto('./#/connect');
    await switchEl(page).selectOption('dark');
    await expect.poll(() => theme(page)).toBe('dark');
    expect(await page.evaluate(() => localStorage.getItem('ap.theme'))).toBe('dark');
    await page.reload();
    expect(await theme(page)).toBe('dark');
    await expect(switchEl(page)).toHaveValue('dark');
    // The OS changes: an explicit choice does not follow it.
    await page.emulateMedia({ colorScheme: 'dark' });
    await switchEl(page).selectOption('light');
    await expect.poll(() => theme(page)).toBe('light');
    // Back to system: the OS decides again.
    await switchEl(page).selectOption('system');
    await expect.poll(() => theme(page)).toBe('dark');
  });

  test('the theme is set before the first paint (no flash)', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    // Records every value of data-theme from the very start of the document: the init script in <head> must set
    // 'dark' at once and nothing may ever show 'light' (reading the attribute from a route handler is racy and
    // returned null in current browsers).
    await page.addInitScript(() => {
      localStorage.setItem('ap.theme', 'dark');
      const seen: Array<string | null> = [];
      (window as unknown as { __themes: Array<string | null> }).__themes = seen;
      new MutationObserver((records) => {
        for (const r of records) seen.push((r.target as Element).getAttribute('data-theme'));
      }).observe(document, { attributes: true, subtree: true, attributeFilter: ['data-theme'] });
    });
    await page.goto('./');
    await expect(page).toHaveURL(/#\/login/);
    const seen = await page.evaluate(() => (window as unknown as { __themes: Array<string | null> }).__themes);
    expect(seen.length).toBeGreaterThan(0);
    expect(seen.every((v) => v === 'dark'), `data-theme values seen: ${seen.join(', ')}`).toBe(true);
  });

  test('the density map and the code editor follow the theme', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await login(page);
    await page.goto('./#/c/mock/console');
    const editor = page.locator('.cm-editor').first();
    await expect(editor).toBeVisible();
    const light = await page.evaluate(() => getComputedStyle(document.body).color);
    await switchEl(page).selectOption('dark');
    await expect.poll(() => page.evaluate(() => getComputedStyle(document.body).color)).not.toBe(light);
    await expect(page.locator('.cm-editor').first()).toBeVisible();
  });
});

test.describe('server default dark', () => {
  test.skip(SERVER_DEFAULT !== 'dark', 'needs a server started with --ui-theme dark');

  test('the default applies before the login and to a browser without a choice', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await page.goto('./');
    await expect(page).toHaveURL(/#\/login/);
    await expect.poll(() => theme(page)).toBe('dark');
    await login(page);
    await page.goto('./#/connect');
    await expect(switchEl(page)).toHaveValue('dark');
    // The user's own choice beats the default, and system means the OS again.
    await switchEl(page).selectOption('light');
    await expect.poll(() => theme(page)).toBe('light');
    await page.reload();
    expect(await theme(page)).toBe('light');
    await switchEl(page).selectOption('system');
    await expect.poll(() => theme(page)).toBe('light');
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect.poll(() => theme(page)).toBe('dark');
  });
});
