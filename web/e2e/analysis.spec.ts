import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Analysis screen (backlog item 22) on the mock: analyzing, the three views, the hover
 * highlight in the source text, explain with changed tokens, the custom mode, the field mode of an
 * index, errors, the token cap, state kept across tabs, the keyboard, a narrow window, and both
 * themes. Elements are found by role, label, and data-testid. Needs a mock with a few hundred
 * indices (the group in scripts/e2e.sh).
 */

async function openAnalysis(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Analysis');
  await expect(page.getByTestId('analysis')).toBeVisible();
}

const run = (page: Page) => page.getByTestId('analysis-run');
const rows = (page: Page) => page.getByTestId('analysis-row');

async function example(page: Page, id: string): Promise<void> {
  await page.getByTestId(`analysis-example-${id}`).click();
}

/** A mock index that defines its own analysis (names starting with logs-). */
async function analysisIndex(page: Page): Promise<string> {
  const res = await page.request.get('api/c/' + CLUSTER + '/indices?limit=100&q=logs-');
  const names = ((await res.json()).rows as { name: string }[]).map((r) => r.name);
  const name = names.find((n) => n.startsWith('logs-'));
  expect(name).toBeTruthy();
  return name!;
}

test('the standard example gives a table with typed tokens', async ({ page }) => {
  await openAnalysis(page);
  await example(page, 'standard');
  await expect(page.getByTestId('analysis-text')).toHaveValue(/QUICK/);
  await run(page).click();
  await expect(page.getByTestId('analysis-count')).toHaveText('11 tokens');
  await expect(page.getByTestId('analysis-took')).toHaveText(/\d+ ms/);
  await expect(rows(page).first()).toContainText('the');
  await expect(rows(page).nth(1)).toContainText('2');
  await expect(rows(page).nth(1)).toContainText('<NUM>');
  await expect(rows(page).nth(2)).toContainText('quick');
  await expect(rows(page).nth(2)).toContainText('6–11');
  await expect(page.getByRole('columnheader', { name: /Position/ })).toBeVisible();
  await expect(page.getByTestId('analysis-truncated')).toHaveCount(0);
});

test('hovering a token highlights its span in the source text, in the table and in the strip', async ({ page }) => {
  await openAnalysis(page);
  await example(page, 'standard');
  await run(page).click();
  await expect(rows(page).first()).toBeVisible();
  await expect(page.getByTestId('analysis-highlight')).toHaveCount(0);
  await rows(page).nth(2).hover();
  await expect(page.getByTestId('analysis-highlight')).toHaveText('QUICK');
  await page.getByTestId('analysis-view-strip').click();
  await expect(page.getByTestId('analysis-strip')).toBeVisible();
  const chips = page.getByTestId('analysis-token');
  await expect(chips).toHaveCount(11);
  await chips.nth(3).hover();
  await expect(page.getByTestId('analysis-highlight')).toHaveText('Brown');
  // Keyboard focus does the same.
  await chips.nth(0).focus();
  await expect(page.getByTestId('analysis-highlight')).toHaveText('The');
  await page.mouse.move(0, 0);
  await page.getByTestId('analysis-source').hover();
  await expect(page.getByTestId('analysis-source')).toContainText('lazy dog');
});

test('the custom example with explain shows every stage and marks the changed tokens', async ({ page }) => {
  await openAnalysis(page);
  await example(page, 'custom');
  await expect(page.getByTestId('analysis-mode-custom')).toBeChecked();
  await expect(page.getByTestId('analysis-explain')).toBeChecked();
  await run(page).click();
  await expect(page.getByTestId('analysis-count')).toHaveText('5 tokens');
  await page.getByTestId('analysis-view-stages').click();
  const stages = page.getByTestId('analysis-stage');
  // html_strip, the tokenizer, lowercase, asciifolding.
  await expect(stages).toHaveCount(4);
  await expect(stages.nth(0)).toContainText('Character filter: html_strip');
  await expect(page.getByTestId('analysis-filtered')).toHaveText('Crème Brûlée à la Maison');
  await expect(stages.nth(1)).toContainText('Tokenizer: standard');
  await expect(stages.nth(2)).toContainText('Token filter: lowercase');
  await expect(stages.nth(2).locator('[data-status="changed"]').first()).toContainText('was Crème');
  await expect(stages.nth(3).locator('[data-status="changed"]').first()).toContainText('creme');
  await expect(stages.nth(3).locator('[data-status="changed"]').first()).toContainText('was crème');
  await expect(stages.nth(3).locator('[data-status="same"]').first()).toContainText('la');
  // The offsets still point into the original text, tags included.
  await stages.nth(1).getByTestId('analysis-stage-token').first().hover();
  await expect(page.getByTestId('analysis-highlight')).toHaveText('Crème');
});

test('the custom mode builds its own chain from a tokenizer and tag lists', async ({ page }) => {
  await openAnalysis(page);
  await page.getByTestId('analysis-mode-custom').check();
  await page.getByTestId('analysis-tokenizer').selectOption('whitespace');
  const filters = page.getByTestId('analysis-filters-input');
  await filters.fill('uppercase');
  await filters.press('Enter');
  await filters.fill('reverse');
  await filters.press('Enter');
  await expect(page.getByRole('button', { name: 'Remove uppercase' })).toBeVisible();
  await page.getByTestId('analysis-text').fill('ab cd');
  await run(page).click();
  await expect(rows(page).first()).toContainText('BA');
  await expect(rows(page).nth(1)).toContainText('DC');
  await page.getByRole('button', { name: 'Remove reverse' }).click();
  await run(page).click();
  await expect(rows(page).first()).toContainText('AB');
});

test('the field mode lists the text fields of an index and uses the field analyzer', async ({ page }) => {
  await openAnalysis(page);
  const index = await analysisIndex(page);
  await page.getByTestId('analysis-mode-field').check();
  await expect(page.getByTestId('analysis-field')).toBeDisabled();
  const combo = page.getByTestId('analysis-index');
  await combo.fill(index.slice(0, 12));
  const option = page.getByTestId('analysis-index-option').filter({ hasText: new RegExp(`^\\s*${index}\\s*$`) });
  await expect(option).toBeVisible();
  await combo.press('ArrowDown');
  await option.click();
  await expect(combo).toHaveValue(index);
  await expect(page.getByTestId('analysis-info')).toContainText('2 analyzers');
  await page.getByTestId('analysis-field').selectOption('message');
  await expect(page.getByTestId('analysis-field-analyzer')).toContainText('Analyzer: ap_text');
  await page.getByTestId('analysis-text').fill('<b>Café</b> and the cat');
  await run(page).click();
  await expect(page.getByTestId('analysis-count')).toHaveText('3 tokens');
  await expect(rows(page).first()).toContainText('cafe');
  // The analyzer mode offers what the index defines.
  await page.getByTestId('analysis-mode-analyzer').check();
  await expect(page.getByTestId('analysis-analyzer').locator('option[value="a:ap_ws_lower"]')).toHaveCount(1);
  await expect(page.getByTestId('analysis-analyzer').locator('option[value="n:ap_lower"]')).toHaveCount(1);
});

test('a missing input is explained and an Elasticsearch error is shown as it is', async ({ page }) => {
  await openAnalysis(page);
  await run(page).click();
  await expect(page.getByTestId('analysis-problem')).toHaveText('Type some text to analyze.');
  await page.getByTestId('analysis-mode-custom').check();
  const filters = page.getByTestId('analysis-filters-input');
  await filters.fill('no_such_filter');
  await filters.press('Enter');
  await page.getByTestId('analysis-text').fill('abc');
  await run(page).click();
  const error = page.getByTestId('analysis-error').getByRole('alert');
  await expect(error).toContainText('no_such_filter');
  await expect(error).toContainText('illegal_argument_exception');
  await expect(page.getByTestId('analysis-table')).toHaveCount(0);
});

test('a very long token list is cut and the notice says so', async ({ page }) => {
  await openAnalysis(page);
  await page.getByTestId('analysis-analyzer').selectOption('a:whitespace');
  await page.getByTestId('analysis-text').fill('a '.repeat(12_000));
  await run(page).click();
  await expect(page.getByTestId('analysis-truncated')).toContainText('10,000');
  await expect(page.getByTestId('analysis-count')).toHaveText('10,000 tokens');
  // The table shows a window and loads more on request.
  await expect(rows(page)).toHaveCount(500);
  await page.getByTestId('analysis-more').click();
  await expect(rows(page)).toHaveCount(1000);
});

test('Ctrl/Cmd+Enter analyzes, and the form and the result survive a visit to another tab', async ({ page }) => {
  await openAnalysis(page);
  await page.getByTestId('analysis-analyzer').selectOption('a:simple');
  const text = page.getByTestId('analysis-text');
  await text.fill('Hello, World 42');
  await text.press('ControlOrMeta+Enter');
  await expect(page.getByTestId('analysis-count')).toHaveText('2 tokens');
  await goToTab(page, 'Cat');
  await expect(page.getByTestId('analysis')).toHaveCount(0);
  await goToTab(page, 'Analysis');
  await expect(page.getByTestId('analysis-text')).toHaveValue('Hello, World 42');
  await expect(page.getByTestId('analysis-analyzer')).toHaveValue('a:simple');
  await expect(page.getByTestId('analysis-count')).toHaveText('2 tokens');
  // Nothing of it is persisted in the browser.
  const stored = await page.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
  expect(stored).not.toContain('Hello, World');
});

test('hints explain position, offsets, type, and explain', async ({ page }) => {
  await openAnalysis(page);
  await example(page, 'keyword');
  await run(page).click();
  await expect(rows(page).first()).toBeVisible();
  for (const [name, text] of [
    ['About the position', /gap/],
    ['About the offsets', /UTF-16/],
    ['About the token type', /<ALPHANUM>/],
  ] as const) {
    await page.getByRole('button', { name, exact: true }).focus();
    await expect(page.getByTestId('hint-text')).toContainText(text);
  }
  await page.getByRole('button', { name: 'About explain' }).focus();
  await expect(page.getByTestId('hint-text')).toContainText('every stage');
});

test('a 400 px window has no horizontal scrolling and keeps every control reachable', async ({ page }) => {
  await page.setViewportSize({ width: 400, height: 800 });
  await openAnalysis(page);
  await example(page, 'custom');
  await run(page).click();
  await expect(page.getByTestId('analysis-count')).toBeVisible();
  await page.getByTestId('analysis-view-stages').click();
  await expect(page.getByTestId('analysis-stages')).toBeVisible();
  // The top bar of the app is not under test here: only what the Analysis screen draws.
  const widest = await page.evaluate(() =>
    [...document.querySelectorAll('[data-testid="analysis"] *')]
      .filter((e) => e.getBoundingClientRect().right > window.innerWidth + 1)
      .slice(0, 6)
      .map((e) => `${e.tagName}.${(e as HTMLElement).className}`),
  );
  expect(widest).toEqual([]);
  const wide = await page.evaluate(() => {
    const root = document.querySelector('[data-testid="analysis"]') as HTMLElement;
    return root.scrollWidth - root.clientWidth;
  });
  expect(wide).toBeLessThanOrEqual(0);
});

for (const scheme of ['light', 'dark'] as const) {
  test(`the ${scheme} theme shows the result and the highlight`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await openAnalysis(page);
    await example(page, 'standard');
    await run(page).click();
    await rows(page).nth(2).hover();
    const mark = page.getByTestId('analysis-highlight');
    await expect(mark).toHaveText('QUICK');
    const colors = await mark.evaluate((el) => {
      const s = getComputedStyle(el);
      return { bg: s.backgroundColor, fg: s.color, page: getComputedStyle(document.body).backgroundColor };
    });
    expect(colors.bg).not.toBe('rgba(0, 0, 0, 0)');
    expect(colors.bg).not.toBe(colors.page);
    expect(colors.fg).not.toBe(colors.bg);
    const dark = colors.page.match(/\d+/g)!.map(Number).reduce((a, b) => a + b, 0) < 300;
    expect(dark).toBe(scheme === 'dark');
  });
}
