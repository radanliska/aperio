import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * Autocomplete in the REST console on the mock: endpoint and name suggestions in the path box,
 * body keys and values from the catalog, field names from the mapping of the index in the path
 * (the mock's `explorer-demo` has one), the keyboard (arrows, Enter, Tab, Escape), no request
 * storm while typing, and a 320 px window. Needs a mock with a few hundred indices.
 */

async function openConsole(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'REST console');
  await expect(page.getByTestId('console')).toBeVisible();
}

const path = (page: Page) => page.getByTestId('console-path');
const options = (page: Page) => page.getByTestId('console-path-option');
const body = (page: Page) => page.getByTestId('console-body');
const popup = (page: Page) => body(page).locator('.cm-tooltip-autocomplete');
const popupLabels = (page: Page) => popup(page).locator('.cm-completionLabel');

async function focusBody(page: Page): Promise<void> {
  await expect(body(page)).toHaveAttribute('data-engine', 'codemirror');
  await body(page).locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
}

test('the path box suggests endpoints and completes with the keyboard', async ({ page }) => {
  await openConsole(page);
  await path(page).fill('');
  await path(page).pressSequentially('/_cat/ind');
  await expect(options(page).first()).toBeVisible();
  await expect(options(page).filter({ hasText: /^indices/ })).toHaveCount(1);
  await path(page).press('ArrowDown');
  await path(page).press('Enter');
  await expect(path(page)).toHaveValue(/^\/_cat\/indices\/?$/);
  // Enter with nothing highlighted still sends the request (no request went out by picking).
  await path(page).fill('/_cluster/health');
  await path(page).press('Enter');
  await expect(page.getByTestId('console-status')).toBeVisible();
});

test('the path box suggests a method word and names of the cluster', async ({ page }) => {
  await openConsole(page);
  await path(page).fill('');
  await path(page).pressSequentially('PO');
  await expect(options(page).filter({ hasText: /^POST/ })).toHaveCount(1);
  await path(page).press('ArrowDown');
  await path(page).press('Tab');
  await expect(page.getByTestId('console-method')).toHaveValue('POST');
  await expect(path(page)).toHaveValue('/');

  await page.getByTestId('console-method').selectOption('GET');
  await path(page).fill('');
  await path(page).pressSequentially('/_ilm/policy/');
  await expect(options(page).first()).toBeVisible();
  await path(page).press('Escape');
  await expect(page.getByTestId('console-path-list')).toHaveCount(0);
});

test('a path of another method is suggested with a badge and accepting it switches the method', async ({ page }) => {
  await openConsole(page);
  await page.getByTestId('console-method').selectOption('PUT');
  await path(page).fill('');
  await path(page).pressSequentially('/_cat/ind');
  const row = options(page).filter({ hasText: /^indices/ });
  await expect(row).toHaveCount(1);
  const badge = row.getByRole('img', { name: /Needs method GET/ });
  await expect(badge).toHaveText('GET');
  const scan = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
    .include('[data-testid="console-path-list"]')
    .analyze();
  expect(scan.violations).toEqual([]);
  await path(page).press('ArrowDown');
  await path(page).press('Enter');
  await expect(path(page)).toHaveValue(/^\/_cat\/indices\/?$/);
  await expect(page.getByTestId('console-method')).toHaveValue('GET');

  // Options of the selected method come first and carry no badge.
  await page.getByTestId('console-method').selectOption('PUT');
  await path(page).fill('');
  await path(page).pressSequentially('/_');
  await expect(options(page).first()).toBeVisible();
  await expect(options(page).first().getByRole('img')).toHaveCount(0);
});

test('name lookups are debounced and cached, not one request per keystroke', async ({ page }) => {
  await openConsole(page);
  const lookups: string[] = [];
  page.on('request', (r) => {
    const u = r.url();
    if (r.method() === 'GET' && /\/(indices|aliases|data-streams|ilm\/policies)\?/.test(u)) lookups.push(u);
  });
  await path(page).fill('');
  await path(page).pressSequentially('/logs-0001', { delay: 20 });
  await expect(path(page)).toHaveValue('/logs-0001');
  await page.waitForTimeout(600);
  // A burst of 10 keystrokes costs at most a handful of lookups (three lists per settled text).
  expect(lookups.length).toBeLessThanOrEqual(9);
});

test('body keys come from the catalog and Enter accepts, Escape closes without leaving the editor', async ({ page }) => {
  await openConsole(page);
  await page.getByTestId('console-method').selectOption('GET');
  await path(page).fill('/explorer-demo/_search');
  await focusBody(page);
  await page.keyboard.type('{"query": {"bo');
  await expect(popup(page)).toBeVisible();
  await expect(popupLabels(page).filter({ hasText: /^bool$/ })).toHaveCount(1);
  await page.keyboard.press('Enter');
  const text = body(page).locator('.cm-content');
  await expect(text).toContainText('"bool"');

  // Inside bool the clauses are offered; Escape closes the popup and the focus stays in the editor.
  await page.keyboard.type('"mu');
  await expect(popupLabels(page).filter({ hasText: /^must$/ })).toHaveCount(1);
  await expect(popupLabels(page).filter({ hasText: /^must_not$/ })).toHaveCount(1);
  await page.keyboard.press('Escape');
  await expect(popup(page)).toHaveCount(0);
  await expect(text).toBeFocused();

  // Value hints: an enum.
  await focusBody(page);
  await page.keyboard.type('{"sort": [{"id": {"order": "');
  await expect(popupLabels(page).filter({ hasText: /^desc$/ })).toHaveCount(1);
  await page.keyboard.press('ArrowDown');
  // Under load the key can be handled before the list settles: accept only once "desc" is the selected row.
  await expect(popup(page).locator('[aria-selected="true"]')).toContainText('desc');
  await page.keyboard.press('Tab');
  await expect(text).toContainText('"order": "desc"');
});

test('field names come from the mapping of the index in the path, fetched once', async ({ page }) => {
  await openConsole(page);
  let mappingCalls = 0;
  page.on('request', (r) => {
    if (r.url().includes('/mapping-fields')) mappingCalls++;
  });
  await page.getByTestId('console-method').selectOption('GET');
  await path(page).fill('/explorer-demo/_search');
  await focusBody(page);
  await page.keyboard.type('{"query": {"match": {"');
  await expect(popupLabels(page).filter({ hasText: /^title$/ })).toHaveCount(1);
  await expect(popupLabels(page).filter({ hasText: /^address\.city$/ })).toHaveCount(1);
  await page.keyboard.type('ti');
  await expect(popupLabels(page).filter({ hasText: /^title$/ })).toHaveCount(1);
  await page.keyboard.press('Escape');
  expect(mappingCalls).toBe(1);
});

test('a path without an index offers no field names', async ({ page }) => {
  await openConsole(page);
  await page.getByTestId('console-method').selectOption('GET');
  await path(page).fill('/_search');
  await focusBody(page);
  await page.keyboard.type('{"query": {"match": {"');
  await page.waitForTimeout(400);
  await expect(popup(page)).toHaveCount(0);
});

test('the popups fit a 320 px window', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await openConsole(page);
  await path(page).fill('');
  await path(page).pressSequentially('/_cat/');
  const list = page.getByTestId('console-path-list');
  await expect(list).toBeVisible();
  let box = (await list.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(320);

  await page.getByTestId('console-method').selectOption('GET');
  await path(page).fill('/explorer-demo/_search');
  await focusBody(page);
  await page.keyboard.type('{"');
  await expect(popup(page)).toBeVisible();
  box = (await popup(page).boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(320);
  // No horizontal scroll was introduced.
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
});

test('the popup follows the dark theme', async ({ page }) => {
  await openConsole(page);
  await page.evaluate(() => document.documentElement.setAttribute('data-theme', 'dark'));
  await page.getByTestId('console-method').selectOption('GET');
  await path(page).fill('/explorer-demo/_search');
  await focusBody(page);
  await page.keyboard.type('{"');
  await expect(popup(page)).toBeVisible();
  const colors = await popup(page).evaluate((el) => {
    const s = getComputedStyle(el);
    return { bg: s.backgroundColor, fg: s.color };
  });
  expect(colors.bg).not.toBe('rgba(0, 0, 0, 0)');
  expect(colors.bg).not.toBe(colors.fg);
});
