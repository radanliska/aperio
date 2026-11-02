import { expect, test } from '@playwright/test';

/**
 * The browser is served the precompressed Brotli copy of the main script and styles, and the
 * app still loads from them (the CSP spec covers the rest of the app under the same build).
 */
test('the main script and stylesheet arrive Brotli-compressed', async ({ page }) => {
  const seen: Record<string, { encoding: string | undefined; vary: string | undefined }> = {};
  page.on('response', (r) => {
    const m = /\/assets\/[^/]+\.(js|css)$/.exec(new URL(r.url()).pathname);
    if (m) seen[m[1]] = { encoding: r.headers()['content-encoding'], vary: r.headers()['vary'] };
  });
  await page.goto('./');
  await expect(page.getByLabel('Username')).toBeVisible();
  expect(seen['js']?.encoding).toBe('br');
  expect(seen['js']?.vary).toBe('Accept-Encoding');
  expect(seen['css']?.encoding).toBe('br');
});
