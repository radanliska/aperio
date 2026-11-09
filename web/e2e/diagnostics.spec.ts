import { readFile } from 'node:fs/promises';
import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, PASS, goToTab, login, waitForRows } from './helpers';

/**
 * The Diagnostics screen (extended debug mode): status, switch on and off, the badge, the
 * traffic that fills the buffers, and the downloaded bundle. Debug mode is off at start-up and
 * `debug.allow_runtime_toggle` is true by default, so a plain mock-backed server is enough.
 */
const badge = (page: Page) => page.getByTestId('debug-badge');
const status = (page: Page) => page.getByTestId('diag-status');
const toggle = (page: Page) => page.getByTestId('diag-toggle');

/** Events in the server buffer as the screen shows them ("12 events, 3.4 KB of 8 MB"). */
async function bufferEvents(page: Page): Promise<number> {
  const text = (await page.getByTestId('diag-buffer').innerText()).replace(/,/g, '');
  const m = /^(\d+) events/.exec(text);
  if (!m) throw new Error(`cannot parse the buffer text: "${text}"`);
  return Number(m[1]);
}

/** The `X-Aperio-Debug` header of a plain API answer, with the session cookie of the page. */
async function debugHeader(page: Page): Promise<string | undefined> {
  const res = await page.request.get(new URL('api/clusters', page.url()).toString());
  expect(res.ok()).toBe(true);
  return res.headers()['x-aperio-debug'];
}

const size = (v: unknown): number => (Array.isArray(v) ? v.length : v && typeof v === 'object' ? Object.keys(v).length : 0);

test('diagnostics: off by default, switch on, traffic, bundle, switch off', async ({ page }) => {
  await login(page);

  // While debug is off the tab is not listed and the palette has no Diagnostics screen, only the command.
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(page.getByTestId('nav')).toBeVisible();
  await expect(page.getByTestId('nav').getByRole('link', { name: 'Diagnostics', exact: true })).toHaveCount(0);
  await page.keyboard.press('Control+k');
  await page.getByTestId('switcher-input').fill('diagnostics');
  await expect(page.locator('[data-testid="switcher-option"][data-id="diagnostics"]')).toHaveCount(0);
  await page.getByTestId('switcher-input').fill('switch on debug');

  // Entry 1: the command of the palette switches debug on and opens the screen.
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/diagnostics$`));
  await expect(page.getByTestId('diagnostics')).toBeVisible();
  await expect(status(page)).toHaveAttribute('data-state', 'on');
  await expect(page.getByTestId('nav').getByRole('link', { name: 'Diagnostics', exact: true })).toBeVisible();

  // The route outside a cluster and the links to it show up while debug is on.
  await page.goto('./#/connect');
  await expect(page.getByTestId('diagnostics-link')).toBeVisible();
  await expect(page.getByTestId('connect-diagnostics-link')).toBeVisible();
  await page.getByTestId('diagnostics-link').click();
  await expect(page).toHaveURL(/#\/diagnostics$/);
  await expect(page.getByTestId('diagnostics')).toBeVisible();
  await page.goto('./#/diagnostics');
  await expect(status(page)).toHaveAttribute('data-state', 'on');
  await expect(status(page)).toHaveAttribute('data-level', 'debug');
  await expect(page.getByTestId('diag-state')).toHaveText(/On \(debug\)/);
  await expect(page.getByTestId('diag-remaining')).toHaveText(/^(\d+:\d\d|never)$/);
  await expect(page.getByTestId('diag-since')).not.toBeEmpty();
  await expect(badge(page)).toBeVisible();
  await expect(badge(page)).toHaveText('DEBUG');
  await expect(badge(page)).toHaveAttribute('href', /#\/diagnostics$/);
  await expect(badge(page)).toHaveAttribute('title', /Extended debug mode is on; click to open Diagnostics/);
  await expect(toggle(page)).toHaveText('Switch off');
  expect(await debugHeader(page)).toBe('debug');
  const before = await bufferEvents(page);

  // Traffic: open a cluster, refresh, and visit another screen.
  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await expect(page.getByTestId('nav')).toBeVisible();
  await expect(badge(page)).toBeVisible();
  const summary = page.waitForResponse((r) => /\/api\/c\/[^/]+\/summary/.test(r.url()) && r.ok());
  await page.getByRole('button', { name: 'Refresh now' }).click();
  await summary;
  await goToTab(page, 'Indices');
  await waitForRows(page);

  // The Diagnostics tab sits in the top navigation; its counters moved.
  await goToTab(page, 'Diagnostics');
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/diagnostics$`));
  await expect(status(page)).toHaveAttribute('data-state', 'on');
  await expect.poll(() => bufferEvents(page)).toBeGreaterThan(before);
  await expect(badge(page)).toHaveAttribute('href', new RegExp(`#/c/${CLUSTER}/diagnostics$`));

  // Download: the browser events are sent first, so the bundle holds them.
  const [download] = await Promise.all([page.waitForEvent('download'), page.getByTestId('diag-download').click()]);
  expect(download.suggestedFilename()).toMatch(/^aperio-diagnostics.*\.json$/);
  const file = await download.path();
  const text = await readFile(file, 'utf8');
  const bundle = JSON.parse(text) as Record<string, unknown>;
  for (const section of ['summary', 'server_events', 'browser_events']) {
    expect(bundle, `section ${section}`).toHaveProperty(section);
    expect(size(bundle[section]), `section ${section} is not empty`).toBeGreaterThan(0);
  }
  const browser = bundle['browser_events'] as Array<{ kind?: string }>;
  expect(browser.some((e) => e.kind === 'api')).toBe(true);
  expect(text).not.toContain(PASS);
  await expect(page.getByTestId('diag-error')).toHaveCount(0);

  // Switch off: the badge goes, the header goes, the tab goes, and the screen shows the hint.
  await toggle(page).click();
  await expect(page.getByTestId('diag-off-hint')).toBeVisible();
  await expect(badge(page)).toHaveCount(0);
  await expect(page.getByTestId('nav').getByRole('link', { name: 'Diagnostics', exact: true })).toHaveCount(0);
  expect(await debugHeader(page)).toBeUndefined();
  await page.reload();
  await expect(page.getByTestId('diag-off-hint')).toBeVisible();
  await expect(badge(page)).toHaveCount(0);
});

test('diagnostics: a direct visit while debug is off shows a hint instead of the controls', async ({ page }) => {
  await login(page);
  await page.goto('./#/diagnostics');
  await expect(page.getByTestId('diag-off-hint')).toContainText('Extended debug mode is off');
  await expect(page.getByTestId('diag-off-hint')).toContainText('Ctrl+K');
  await expect(toggle(page)).toHaveCount(0);
  await page.goto(`./#/c/${CLUSTER}/diagnostics`);
  await expect(page.getByTestId('diag-off-hint')).toBeVisible();
  // Outside a cluster, Ctrl+K offers the command too.
  await page.goto('./#/connect');
  await expect(page.getByTestId('diagnostics-link')).toHaveCount(0);
  await page.keyboard.press('Control+k');
  await page.getByTestId('switcher-input').fill('debug');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/diagnostics$/);
  await expect(status(page)).toHaveAttribute('data-state', 'on');
  await toggle(page).click();
  await expect(page.getByTestId('diag-off-hint')).toBeVisible();
});

test('diagnostics: the screen explains what is and is not collected', async ({ page }) => {
  await login(page);
  await page.goto('./#/connect');
  await page.keyboard.press('Control+k');
  await page.getByTestId('switcher-input').fill('switch on debug');
  await page.keyboard.press('Enter');
  await expect(status(page)).toHaveAttribute('data-state', 'on');
  const panel = page.getByTestId('diagnostics');
  await expect(panel).toBeVisible();
  await expect(panel).toContainText('What is collected');
  await expect(panel).toContainText('What is never collected');
  await expect(panel).toContainText('Authorization headers');
  await expect(panel).toContainText('Download it before you switch debug mode off');
  await expect(page.getByTestId('diag-download')).toBeEnabled();
  await toggle(page).click();
});
