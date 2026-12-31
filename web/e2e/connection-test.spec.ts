import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, PASS, USER, login } from './helpers';

/**
 * "Test connection" on the Connect page (ARCHITECTURE 5.42): one line per stage for a configured cluster and for a
 * typed address, the connection doctor's cause with its certainty badge and Hint under the failed stage, the
 * accounts (none, right, wrong), and that the password never shows in the result. Runs against the synthetic mock
 * (which needs the account `APERIO_E2E_USER` / `APERIO_E2E_PASS`), with `APERIO_E2E_MOCK` naming its base URL.
 * `scripts/e2e.sh` runs it as `connection-test`; by hand:
 *   npx playwright test connection-test --config web/playwright.config.ts   (APERIO_E2E_URL = ap-server, APERIO_E2E_MOCK = the mock)
 */
test.describe.configure({ mode: 'serial' });

const MOCK = process.env['APERIO_E2E_MOCK'] ?? '';

async function openConnect(page: Page): Promise<void> {
  await login(page);
  await page.goto('./#/connect');
  await expect(page.getByRole('heading', { name: 'Connect to a cluster' })).toBeVisible();
}

const stage = (page: Page, id: string) => page.getByTestId(`probe-stage-${id}`);

test('a configured cluster that wants credentials is reachable, and a right account passes every stage', async ({ page }) => {
  await openConnect(page);
  await page.getByTestId(`probe-open-${CLUSTER}`).click();
  await page.getByTestId('probe-run').click();
  await expect(page.getByTestId('probe-summary')).toContainText('asks for credentials');
  await expect(stage(page, 'http')).toHaveAttribute('data-status', 'ok');
  await expect(stage(page, 'auth')).toHaveAttribute('data-code', 'needs_credentials');

  await page.getByTestId('probe-username').fill(USER);
  await page.getByTestId('probe-password').fill(PASS);
  await page.getByTestId('probe-run').click();
  // The synthetic cluster is red, so the last line is a warning, not a failure.
  await expect(page.getByTestId('probe-summary')).toContainText(/Everything works\.|worth a look/);
  await expect(page.locator('[data-testid="probe-result"] [data-status="failed"]')).toHaveCount(0);
  await expect(stage(page, 'identity')).toContainText(/Elasticsearch \d+\.\d+/);
  await expect(stage(page, 'health')).toContainText('cluster status');
  // One ordered list, seven lines, each with its word (never color alone).
  await expect(page.locator('[data-testid="probe-result"] ol.stages > li')).toHaveCount(7);
  await expect(page.getByTestId('probe-result')).not.toContainText(PASS);
});

test('a wrong password fails at the account line with a confirmed diagnosis and a Hint', async ({ page }) => {
  await openConnect(page);
  await page.getByTestId(`probe-open-${CLUSTER}`).click();
  await page.getByTestId('probe-username').fill(USER);
  await page.getByTestId('probe-password').fill('definitely-not-the-password');
  await page.getByTestId('probe-run').click();
  await expect(page.getByTestId('probe-summary')).toContainText('Account');
  const auth = stage(page, 'auth');
  await expect(auth).toHaveAttribute('data-status', 'failed');
  await expect(auth.getByText('Failed', { exact: true })).toBeVisible();
  await expect(auth.getByTestId('diagnosis-certainty')).toHaveText(/^Confirmed$/);
  await expect(auth.getByTestId('diagnosis-fix')).toBeVisible();
  await expect(auth.getByTestId('hint').first()).toBeVisible();
  // The stages after the failed one say they did not run.
  await expect(stage(page, 'health')).toHaveAttribute('data-status', 'skipped');
  await expect(page.getByTestId('probe-result')).not.toContainText('definitely-not-the-password');
});

test('a typed address with nothing listening fails at the connection line: refused', async ({ page }) => {
  await openConnect(page);
  await page.getByPlaceholder('https://es.example.com:9200').fill('http://127.0.0.1:1');
  await page.getByTestId('probe-open-url').click();
  await page.getByTestId('probe-run').click();
  const tcp = stage(page, 'tcp');
  await expect(tcp).toHaveAttribute('data-status', 'failed');
  await expect(tcp.getByTestId('diagnosis-cause')).toContainText('refused');
  await expect(tcp.getByTestId('diagnosis-certainty')).toHaveAttribute('data-level', 'U1');
  await expect(stage(page, 'dns')).toHaveAttribute('data-status', 'ok');
});

test('https to a plain http port is diagnosed on the TLS line', async ({ page }) => {
  test.skip(!MOCK, 'APERIO_E2E_MOCK is not set');
  await openConnect(page);
  await page.getByPlaceholder('https://es.example.com:9200').fill(MOCK.replace('http://', 'https://'));
  await page.getByTestId('probe-open-url').click();
  await page.getByTestId('probe-run').click();
  const tls = stage(page, 'tls');
  await expect(tls).toHaveAttribute('data-status', 'failed');
  await expect(tls.getByTestId('diagnosis')).toHaveAttribute('data-code', 'https_to_http');
});

test('the skipped certificate check is flagged in the result', async ({ page }) => {
  test.skip(!MOCK, 'APERIO_E2E_MOCK is not set');
  await openConnect(page);
  await page.getByPlaceholder('https://es.example.com:9200').fill(MOCK);
  await page.getByLabel('Do not verify the TLS certificate').check();
  await page.getByTestId('probe-open-url').click();
  await page.getByTestId('probe-run').click();
  await expect(page.getByTestId('probe-insecure')).toContainText('Certificate not verified');
});
