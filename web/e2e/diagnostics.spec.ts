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

  // Entry 1: the quick switcher inside a cluster.
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(page.getByTestId('nav')).toBeVisible();
  await page.keyboard.press('Control+k');
  await page.getByTestId('switcher-input').fill('diagnostics');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/diagnostics$`));
  await expect(page.getByTestId('diagnostics')).toBeVisible();
  await expect(status(page)).toHaveAttribute('data-state', 'off');
  await expect(page.getByTestId('diag-state')).toHaveText('Off');
  await expect(badge(page)).toHaveCount(0);
  await expect(toggle(page)).toBeEnabled();
  expect(await debugHeader(page)).toBeUndefined();

  // Entry 2: the route outside a cluster, and the links to it.
  await page.goto('./#/connect');
  await page.getByTestId('diagnostics-link').click();
  await expect(page).toHaveURL(/#\/diagnostics$/);
  await expect(page.getByTestId('diagnostics')).toBeVisible();
  await expect(status(page)).toHaveAttribute('data-state', 'off');
  await expect(badge(page)).toHaveCount(0);
  await page.goto('./#/connect');
  await expect(page.getByTestId('connect-diagnostics-link')).toBeVisible();

  // Switch on at level debug.
  await page.goto('./#/diagnostics');
  await page.getByTestId('diag-level').selectOption('debug');
  await toggle(page).click();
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

  // Switch off: the badge goes, the header goes.
  await toggle(page).click();
  await expect(status(page)).toHaveAttribute('data-state', 'off');
  await expect(page.getByTestId('diag-state')).toHaveText('Off');
  await expect(badge(page)).toHaveCount(0);
  await expect(toggle(page)).toHaveText('Switch on');
  expect(await debugHeader(page)).toBeUndefined();
  await page.reload();
  await expect(page.getByTestId('diagnostics')).toBeVisible();
  await expect(status(page)).toHaveAttribute('data-state', 'off');
  await expect(badge(page)).toHaveCount(0);
});

test('diagnostics: the screen explains what is and is not collected', async ({ page }) => {
  await login(page);
  await page.goto('./#/diagnostics');
  const panel = page.getByTestId('diagnostics');
  await expect(panel).toBeVisible();
  await expect(panel).toContainText('What is collected');
  await expect(panel).toContainText('What is never collected');
  await expect(panel).toContainText('Authorization headers');
  await expect(panel).toContainText('Download it before you switch debug mode off');
  await expect(page.getByTestId('diag-download')).toBeEnabled();
});
