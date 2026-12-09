import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Templates screen (backlog item 20) on the mock, which starts with five composable templates
 * (mock-app, mock-catchall-low, mock-ds, mock-logs, mock-metrics), three component templates
 * (mock-app-mappings, mock-base-settings, mock-unused), and two legacy ones. Covers the three
 * sub-tabs, search and sort, the summary, editing with a JSON error that blocks saving, clone, create,
 * delete with Cancel and confirm, the in-use warning of a component template, simulate, the
 * read-only legacy templates, and a narrow window in light and dark. Elements are found by role and
 * data-testid. The tests share one mock and run in order (one worker).
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;
const dialog = (page: Page) => page.getByTestId('confirm-dialog');
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });
const rowOf = (page: Page, name: string) => rows(page).filter({ hasText: name });

async function open(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Templates');
  await expect(page.getByTestId('tpl-view-root')).toBeVisible();
  await expect(rows(page).first()).toBeVisible();
}

async function setEditor(page: Page, testid: string, text: string): Promise<void> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  await editor.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

test('the three sub-tabs list their templates', async ({ page }) => {
  await open(page);
  await expect(page.getByTestId('tpl-tab-composable')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('tpl-count')).toHaveText(/^5 templates$/);
  await expect(rowOf(page, 'mock-app')).toContainText('150');
  await page.getByTestId('tpl-tab-component').click();
  await expect(page.getByTestId('tpl-count')).toHaveText(/^3 templates$/);
  await expect(rowOf(page, 'mock-base-settings')).toContainText('mock-app, mock-ds');
  await page.getByTestId('tpl-tab-legacy').click();
  await expect(page.getByTestId('tpl-count')).toHaveText(/^2 templates$/);
  await expect(page.getByTestId('tpl-legacy-note')).toBeVisible();
  // Legacy rows have View only.
  await expect(rowOf(page, 'legacy-logs').getByTestId('tpl-edit')).toHaveCount(0);
  await expect(rowOf(page, 'legacy-logs').getByTestId('tpl-delete')).toHaveCount(0);
});

test('search and sort run on the server', async ({ page }) => {
  await open(page);
  await page.getByTestId('tpl-search').fill('mock-app-mappings');
  await expect(page.getByTestId('tpl-count')).toHaveText(/^1 of 5 templates$/);
  await expect(rows(page)).toHaveCount(1);
  await page.getByTestId('tpl-search').fill('zzzz');
  await expect(page.getByText('No template matches the filter.')).toBeVisible();
  await page.getByTestId('tpl-search').fill('');
  const priority = page.getByRole('columnheader', { name: /^Priority/ });
  await priority.getByRole('button', { name: /^Priority/ }).click();
  await expect(priority.getByRole('button', { name: 'About the priority' })).toBeVisible();
  await expect(priority).toHaveAttribute('aria-sort', 'descending');
  await expect(rows(page).first()).toContainText('mock-logs');
});

test('view shows the body and the structured summary', async ({ page }) => {
  await open(page);
  await rowOf(page, 'mock-app').first().getByTestId('tpl-view').click();
  await expect(page.getByTestId('tpl-editor')).toBeVisible();
  await expect(page.getByTestId('tpl-sum-patterns')).toHaveText('app-*');
  await expect(page.getByTestId('tpl-sum-priority')).toHaveText('150');
  await expect(page.getByTestId('tpl-sum-composed')).toContainText('mock-base-settings');
  await expect(page.getByTestId('tpl-sum-datastream')).toHaveText('no');
  await expect(page.getByTestId('tpl-sum-aliases')).toHaveText('app-all');
  await expect(page.getByTestId('tpl-sum-meta')).toContainText('platform');
  await expect(page.getByTestId('tpl-json').locator('.cm-content')).toHaveAttribute('aria-readonly', 'true');
  await expect(page.getByTestId('tpl-save')).toHaveCount(0);
  // A component link opens that component template.
  await page.getByTestId('tpl-sum-component').first().click();
  await expect(page.getByTestId('tpl-editor-title')).toContainText('mock-base-settings');
  await expect(page.getByTestId('tpl-sum-usedby')).toContainText('mock-app');
});

test('edit: a JSON error blocks saving while typing, a valid body is reviewed and saved', async ({ page }) => {
  await open(page);
  await rowOf(page, 'mock-metrics').getByTestId('tpl-edit').click();
  const save = page.getByTestId('tpl-save');
  await expect(save).toBeEnabled();
  await setEditor(page, 'tpl-json', '{"index_patterns": ["metrics-*"], ');
  await expect(save).toBeDisabled();
  await expect(page.getByTestId('tpl-json-status')).toHaveAttribute('data-state', 'invalid');
  await expect(page.getByTestId('tpl-save-blocked')).toBeVisible();
  await setEditor(page, 'tpl-json', '[1]');
  await expect(save).toBeDisabled();
  await setEditor(page, 'tpl-json', '{"index_patterns": ["metrics-*"], "priority": 100, "version": 7, "template": {"settings": {"index": {"number_of_shards": "1"}}}}');
  await expect(save).toBeEnabled();
  await expect(page.getByTestId('tpl-sum-settings')).toHaveText('1 key');
  await save.click();
  await expect(page.getByTestId('confirm-cancel')).toBeFocused();
  await expect(page.getByTestId('tpl-review-request')).toHaveText('PUT /_index_template/mock-metrics');
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
  await save.click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('tpl-notice')).toHaveText(/Saved mock-metrics/);
  await expect(rowOf(page, 'mock-metrics')).toContainText('7');
});

test('clone opens a prefilled copy under a new name; create refuses an existing name', async ({ page }) => {
  await open(page);
  await rowOf(page, 'mock-ds').getByTestId('tpl-clone').click();
  await expect(page.getByTestId('tpl-name')).toHaveValue('mock-ds-copy');
  await expect(page.getByTestId('tpl-clone-note')).toBeVisible();
  await expect(page.getByTestId('tpl-sum-datastream')).toHaveText('yes');
  // Same patterns and priority as the original: Elasticsearch refuses, verbatim, inside the review.
  await page.getByTestId('tpl-save').click();
  await expect(page.getByTestId('tpl-review-request')).toHaveText('PUT /_index_template/mock-ds-copy?create=true');
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page).getByRole('alert')).toContainText('same priority');
  await page.getByTestId('confirm-cancel').click();
  // A name with a bad character is stopped before anything is sent.
  await page.getByTestId('tpl-name').fill('bad name');
  await expect(page.getByTestId('tpl-name-problem')).toBeVisible();
  await expect(page.getByTestId('tpl-save')).toBeDisabled();
  // Change the patterns, and it saves.
  await page.getByTestId('tpl-name').fill('e2e-ds-copy');
  await setEditor(page, 'tpl-json', '{"index_patterns": ["e2e-ds-*"], "priority": 121, "data_stream": {}}');
  await page.getByTestId('tpl-save').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('tpl-notice')).toHaveText(/Saved e2e-ds-copy/);
  await expect(rowOf(page, 'e2e-ds-copy')).toContainText('yes');
});

test('create a composable and a component template from starter bodies', async ({ page }) => {
  await open(page);
  await page.getByTestId('tpl-create').click();
  await page.getByTestId('tpl-name').fill('e2e-new');
  await setEditor(page, 'tpl-json', '{"index_patterns": ["e2e-new-*"], "priority": 77, "composed_of": ["mock-unused"]}');
  await page.getByTestId('tpl-save').click();
  await expect(page.getByTestId('tpl-review-request')).toHaveText('PUT /_index_template/e2e-new?create=true');
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('tpl-notice')).toHaveText(/Saved e2e-new/);
  await expect(rowOf(page, 'e2e-new')).toContainText('mock-unused');
  await page.getByTestId('tpl-tab-component').click();
  await page.getByTestId('tpl-create').click();
  await expect(page.getByTestId('tpl-json').locator('.cm-content')).toContainText('"template"');
  await page.getByTestId('tpl-name').fill('e2e-comp');
  await page.getByTestId('tpl-save').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('tpl-notice')).toHaveText(/Saved e2e-comp/);
  await expect(rowOf(page, 'e2e-comp')).toBeVisible();
});

test('delete asks first; a component in use shows who uses it and Elasticsearch refuses', async ({ page }) => {
  await open(page);
  await rowOf(page, 'e2e-new').getByTestId('tpl-delete').click();
  await expect(page.getByTestId('confirm-cancel')).toBeFocused();
  await expect(dialog(page)).toContainText('e2e-new');
  await page.getByTestId('confirm-cancel').click();
  await expect(rowOf(page, 'e2e-new')).toBeVisible();
  await rowOf(page, 'e2e-new').getByTestId('tpl-delete').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('tpl-notice')).toHaveText(/Deleted e2e-new/);
  await expect(rowOf(page, 'e2e-new')).toHaveCount(0);

  await page.getByTestId('tpl-tab-component').click();
  await rowOf(page, 'mock-base-settings').getByTestId('tpl-delete').click();
  const used = page.getByTestId('tpl-delete-used');
  await expect(used).toContainText('mock-app');
  await expect(used).toContainText('mock-ds');
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page).getByRole('alert').last()).toContainText('still in use');
  await page.getByTestId('confirm-cancel').click();
  await expect(rowOf(page, 'mock-base-settings')).toBeVisible();
  // An unused one has no warning and goes.
  await rowOf(page, 'e2e-comp').getByTestId('tpl-delete').click();
  await expect(page.getByTestId('tpl-delete-unused')).toBeVisible();
  await page.getByTestId('confirm-ok').click();
  await expect(rowOf(page, 'e2e-comp')).toHaveCount(0);
});

test('simulate: an index name, and the body in the editor', async ({ page }) => {
  await open(page);
  await rowOf(page, 'mock-logs').getByTestId('tpl-edit').click();
  await page.getByTestId('tpl-sim-name').fill('logs-2026');
  await page.getByTestId('tpl-sim-name-run').click();
  await expect(page.getByTestId('tpl-sim-winner')).toContainText('mock-logs');
  await expect(page.getByTestId('tpl-sim-winner')).toContainText('This is the template in the editor');
  await page.getByTestId('tpl-sim-name').fill('nothing-matches');
  await page.getByTestId('tpl-sim-name-run').click();
  await expect(page.getByTestId('tpl-sim-nomatch')).toBeVisible();
  await page.getByTestId('tpl-sim-body-run').click();
  const result = page.getByTestId('tpl-sim-body-result');
  await expect(result.getByTestId('tpl-sim-settings')).toContainText('index.refresh_interval');
  await expect(result.getByTestId('tpl-sim-mappings')).toContainText('message');
  // An invalid body disables the simulation.
  await setEditor(page, 'tpl-json', '{"index_patterns": [');
  await expect(page.getByTestId('tpl-sim-body-run')).toBeDisabled();
  // A refusal of Elasticsearch is shown as it is.
  await setEditor(page, 'tpl-json', '{"index_patterns": ["x-*"], "composed_of": ["gone-component"]}');
  await page.getByTestId('tpl-sim-body-run').click();
  await expect(page.getByTestId('tpl-sim').getByRole('alert')).toContainText('gone-component');
});

test('legacy templates open read-only with a note', async ({ page }) => {
  await open(page);
  await page.getByTestId('tpl-tab-legacy').click();
  await rowOf(page, 'legacy-old').getByTestId('tpl-view').click();
  await expect(page.getByTestId('tpl-legacy-note')).toBeVisible();
  await expect(page.getByTestId('tpl-json').locator('.cm-content')).toHaveAttribute('aria-readonly', 'true');
  await expect(page.getByTestId('tpl-sum-patterns')).toHaveText('old-*, older-*');
  await expect(page.getByTestId('tpl-save')).toHaveCount(0);
  await expect(page.getByTestId('tpl-start-edit')).toHaveCount(0);
});

test('light and dark themes and a narrow window fit', async ({ page }) => {
  await open(page);
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 400, height: 800 });
    await page.getByTestId('tpl-tab-composable').click();
    await rowOf(page, 'mock-logs').getByTestId('tpl-view').click();
    await expect(page.getByTestId('tpl-editor')).toBeVisible();
    const wide = await page.getByTestId('tpl-editor').evaluate((root) => {
      const out: string[] = [];
      for (const el of root.querySelectorAll('*')) {
        const b = el.getBoundingClientRect();
        if (b.width > 0 && b.right > window.innerWidth + 1) out.push(`${el.tagName.toLowerCase()} ${Math.round(b.right)}`);
      }
      return out;
    });
    expect(wide, `the editor reaches past the window at 400 px (${scheme})`).toEqual([]);
    await page.screenshot({ path: `e2e/screenshots/templates-narrow-${scheme}.png` });
    await page.getByTestId('tpl-back').click();
    await page.setViewportSize({ width: 1440, height: 900 });
  }
});
