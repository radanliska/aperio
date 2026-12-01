import { defineConfig } from '@playwright/test';

/**
 * E2E tests run against servers that are ALREADY running; this config starts nothing.
 *
 *   APERIO_E2E_URL      base URL of ap-server (default http://127.0.0.1:9150/)
 *   APERIO_E2E_USER     login user (default "elastic": must be valid for the mock ES)
 *   APERIO_E2E_PASS     login password (default "changeme")
 *   APERIO_E2E_CLUSTER  predefined cluster id to open (default "mock"); must point at the
 *                   synthetic ap-mockes cluster with 50k indices and 200 nodes
 *   APERIO_E2E_CHANNEL  browser channel (default "chrome", the installed system Chrome);
 *                   set to "" to use Playwright's bundled chromium
 *   APERIO_E2E_BROWSER  browser engine: "chromium" (default), "firefox" or "webkit"; for firefox and
 *                   webkit no channel is set (Playwright's own builds are used)
 *
 * See web/README.md for the full recipe.
 */
const browserName = (process.env['APERIO_E2E_BROWSER'] ?? 'chromium') as 'chromium' | 'firefox' | 'webkit';
const channel = browserName === 'chromium' ? (process.env['APERIO_E2E_CHANNEL'] ?? 'chrome') : '';

export default defineConfig({
  testDir: './e2e',
  timeout: 120_000,
  expect: { timeout: 15_000 },
  workers: 1,
  fullyParallel: false,
  reporter: [['list']],
  use: {
    baseURL: process.env['APERIO_E2E_URL'] ?? 'http://127.0.0.1:9150/',
    viewport: { width: 1440, height: 900 },
    browserName,
    ...(channel ? { channel } : {}),
    launchOptions: browserName === 'chromium' ? { args: ['--js-flags=--expose-gc'] } : {},
  },
});
