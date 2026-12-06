import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The Data explorer (ARCHITECTURE 5.38) against the mock, whose `explorer-*` indices hold 1,000
 * deterministic documents (`doc-0001` ... `doc-0999` and `large-doc`) in memory. The tests change
 * `explorer-demo` (edit, delete, insert) one after the other, so they run in order; the accessibility
 * scans use `explorer-orders`, which nothing writes to.
 */

const TARGET = 'explorer-demo';
const TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];

const countText = (page: Page) => page.getByTestId('docs-count');
const rows = (page: Page) => page.locator('.body [role="row"]');
const headers = (page: Page) => page.locator('[role="columnheader"]');

async function open(page: Page, target = TARGET): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/explorer/${encodeURIComponent(target)}`);
  await expect(rows(page).first()).toBeVisible();
  await expect(page.getByTestId('doc-open').first()).toBeVisible();
}

async function search(page: Page, mode: 'simple' | 'query_string' | 'id', text: string): Promise<void> {
  await page.getByTestId('explorer-mode').selectOption(mode);
  await page.getByTestId('explorer-search').fill(text);
}

async function replaceEditor(page: Page, json: string): Promise<void> {
  test.skip(
    page.context().browser()?.browserType().name() === 'firefox',
    'Browser limitation: Playwright cannot enter text into the CodeMirror editor in Firefox (insertText, typing and paste events all fail to land); the flow is covered in Chromium and WebKit.',
  );
  const editor = page.getByTestId('doc-editor').locator('.cm-content');
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.insertText(json);
}

test.describe.configure({ mode: 'serial' });

test('nothing is read until the user asks: the Data menu opens a picker, the click opens the table', async ({ page }) => {
  const docCalls: string[] = [];
  page.on('request', (r) => {
    if (/\/indices\/[^/]+\/docs/.test(r.url())) docCalls.push(r.url());
  });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/explorer`);
  await expect(page.getByTestId('explorer-pick-input')).toBeVisible();
  await page.waitForTimeout(500);
  expect(docCalls).toEqual([]);
  await page.getByTestId('explorer-pick-input').fill(TARGET);
  await page.getByTestId('explorer-go').click();
  await expect(page).toHaveURL(new RegExp(`/explorer/${TARGET}`));
  await expect(rows(page).first()).toBeVisible();
  await expect(countText(page)).toHaveText('1,000 documents');
  expect(docCalls.length).toBeGreaterThan(0);
});

test('the index detail and the Indices rows offer Explore documents', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/index/${TARGET}`);
  await page.getByTestId('index-explore').click();
  await expect(page).toHaveURL(new RegExp(`/explorer/${TARGET}`));
  await expect(rows(page).first()).toBeVisible();
});

test('every column header is sortable (aria-sort) or carries the reason it is not; a click sorts on the server', async ({ page }) => {
  await open(page);
  // The column chooser can show every mapped column, so the unsortable ones (text, nested, object) are on screen.
  await page.getByTestId('doc-columns-button').click();
  for (const name of ['blob', 'items', 'count']) {
    const box = page.locator(`[data-testid="doc-columns-panel"] input[data-col="${name}"]`);
    if (!(await box.isChecked())) await box.check();
  }
  await page.keyboard.press('Escape');
  await expect(headers(page).filter({ hasText: /^count/ })).toBeVisible();
  const n = await headers(page).count();
  expect(n).toBeGreaterThan(3);
  let sortable = 0;
  let exempt = 0;
  for (let i = 0; i < n; i++) {
    const h = headers(page).nth(i);
    const aria = await h.getAttribute('aria-sort');
    const reason = await h.getAttribute('data-sort-exempt');
    if (aria !== null) sortable++;
    else {
      exempt++;
      expect((reason ?? '').trim().length, `header ${i} is neither sortable nor marked`).toBeGreaterThan(0);
      expect(await h.getAttribute('title')).toBe(reason);
    }
  }
  expect(sortable).toBeGreaterThan(0);
  expect(exempt).toBeGreaterThan(0);
  const idHeader = headers(page).filter({ hasText: '_id' });
  expect((await idHeader.getAttribute('data-sort-exempt')) ?? '').toMatch(/_id/);

  const count = headers(page).filter({ hasText: /^count/ });
  const sorted = page.waitForRequest((r) => /\/docs\?/.test(r.url()) && /sort=count/.test(r.url()) && /dir=desc/.test(r.url()));
  await count.getByRole('button').click();
  await sorted;
  await expect(count).toHaveAttribute('aria-sort', 'descending');
  await count.getByRole('button').click();
  await expect(count).toHaveAttribute('aria-sort', 'ascending');
});

test('search: the id mode finds one document, a phrase narrows the count, no match says so', async ({ page }) => {
  await open(page);
  await search(page, 'id', 'doc-0042');
  await expect(countText(page)).toHaveText('1 document');
  await expect(page.getByTestId('doc-open')).toHaveText('doc-0042');
  await search(page, 'simple', 'payment');
  await expect(countText(page)).not.toHaveText('1,000 documents');
  await search(page, 'id', 'nope-nope');
  await expect(countText(page)).toHaveText('0 documents');
  await expect(page.getByText('No documents match.')).toBeVisible();
});

test('a table of 1,000 documents keeps at most three windows of rows in the DOM and scrolls', async ({ page }) => {
  await open(page);
  const scroller = page.locator('.scroller');
  await scroller.evaluate((el) => el.scrollTo({ top: el.scrollHeight }));
  await expect(page.getByTestId('doc-open').last()).toBeVisible();
  expect(await rows(page).count()).toBeLessThan(80);
});

test('edit: the diff shows the change, Save asks first, the version moves on', async ({ page }) => {
  await open(page);
  await search(page, 'id', 'doc-0042');
  await expect(countText(page)).toHaveText('1 document');
  await page.getByTestId('doc-open').click();
  const panel = page.getByTestId('doc-panel');
  await expect(panel.getByTestId('doc-facts')).toContainText(TARGET);
  await page.getByTestId('doc-edit').click();
  await replaceEditor(page, '{"id":"doc-0042","title":"edited by the test"}');
  const save = page.getByTestId('doc-save');
  await expect(save).toBeEnabled();
  await save.click();
  const dialog = page.getByTestId('confirm-dialog');
  await expect(dialog.getByRole('heading')).toHaveText(`Replace the document doc-0042 in ${TARGET}?`);
  await expect(page.getByTestId('doc-diff')).toBeVisible();
  await expect(page.locator('[data-testid="doc-diff"] .line.add').first()).toContainText('edited by the test');
  await expect(page.getByTestId('doc-diff-summary')).toContainText('fields changed');
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('doc-notice')).toBeVisible();
  await expect(panel.getByTestId('doc-facts')).toContainText(/Version\s*2/);
});

test('delete: the button stays off until the document id is typed exactly, Enter does not confirm', async ({ page }) => {
  await open(page);
  await search(page, 'id', 'doc-0043');
  await expect(countText(page)).toHaveText('1 document');
  await page.getByTestId('doc-open').click();
  await page.getByTestId('doc-delete').click();
  const ok = page.getByTestId('confirm-ok');
  await expect(page.getByTestId('confirm-dialog').getByRole('heading')).toHaveText(`Delete the document doc-0043 from ${TARGET}?`);
  await expect(ok).toHaveText('Delete document');
  await expect(ok).toBeDisabled();
  const phrase = page.getByTestId('confirm-phrase');
  await phrase.fill('DOC-0043');
  await expect(ok).toBeDisabled();
  await phrase.fill('doc-0043');
  await expect(ok).toBeEnabled();
  await phrase.press('Enter');
  await expect(page.getByTestId('confirm-dialog')).toBeVisible();
  await ok.click();
  await expect(page.getByTestId('doc-panel')).toHaveCount(0);
  await expect(countText(page)).toHaveText('0 documents');
});

test('insert: a new document with its own id is created and found', async ({ page }) => {
  await open(page);
  await page.getByTestId('explorer-insert').click();
  await expect(page.getByTestId('doc-insert-index')).toHaveText(TARGET);
  await page.getByTestId('doc-insert-id').fill('e2e-new');
  await replaceEditor(page, '{"id":"e2e-new","title":"inserted by the test"}');
  await page.getByTestId('doc-insert-review').click();
  await expect(page.getByTestId('confirm-dialog').getByRole('heading')).toHaveText(`Insert this document into ${TARGET}?`);
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('doc-panel')).toHaveCount(0);
  await search(page, 'id', 'e2e-new');
  await expect(countText(page)).toHaveText('1 document');
});

const conflictBody = (message: string) =>
  JSON.stringify({ error: { kind: 'conflict', message, es: { status: 409, type: 'version_conflict_engine_exception', reason: 'version conflict', privilege: null } } });

async function openDoc(page: Page, id: string): Promise<void> {
  await open(page);
  await search(page, 'id', id);
  await expect(countText(page)).toHaveText('1 document');
  await page.getByTestId('doc-open').click();
  await expect(page.getByTestId('doc-facts')).toBeVisible();
}

test('a conflict on save keeps the edit through Reload current version, and the next save carries fresh tokens', async ({ page }) => {
  await openDoc(page, 'doc-0050');
  await page.getByTestId('doc-edit').click();
  await replaceEditor(page, '{"id":"doc-0050","title":"my edit"}');
  let first = true;
  await page.route(/\/docs\/doc-0050(\?|$)/, async (route) => {
    if (route.request().method() === 'PUT' && first) {
      first = false;
      await route.fulfill({ status: 409, contentType: 'application/json', body: conflictBody('The document was changed by someone else after you opened it (now version 9). Reload it to see the current version; your edit was not saved.') });
    } else await route.continue();
  });
  await page.getByTestId('doc-save').click();
  await page.getByTestId('confirm-ok').click();
  const banner = page.getByTestId('doc-conflict');
  await expect(banner).toContainText('changed by someone else');
  const reloaded = page.waitForRequest((r) => r.method() === 'GET' && /\/docs\/doc-0050\?/.test(r.url()));
  await page.getByTestId('doc-reload').click();
  await reloaded;
  await expect(banner).toHaveCount(0);
  await expect(page.getByTestId('doc-editor').locator('.cm-content')).toContainText('my edit');
  await expect(page.getByTestId('doc-save')).toBeEnabled();
  await page.getByTestId('doc-save').click();
  await expect(page.getByTestId('doc-diff')).toBeVisible();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('doc-notice')).toBeVisible();
});

test('a conflict on delete shows the same banner; Reload refreshes the tokens and the delete then goes through', async ({ page }) => {
  await openDoc(page, 'doc-0051');
  let first = true;
  await page.route(/\/docs\/doc-0051(\?|$)/, async (route) => {
    if (route.request().method() === 'DELETE' && first) {
      first = false;
      await route.fulfill({ status: 409, contentType: 'application/json', body: conflictBody('The document was changed by someone else after you opened it; the document was not deleted.') });
    } else await route.continue();
  });
  const del = async () => {
    await page.getByTestId('doc-delete').click();
    await page.getByTestId('confirm-phrase').fill('doc-0051');
    await page.getByTestId('confirm-ok').click();
  };
  await del();
  const banner = page.getByTestId('doc-conflict');
  await expect(banner).toContainText('was not deleted');
  await expect(page.getByTestId('doc-panel')).toBeVisible();
  await page.getByTestId('doc-reload').click();
  await expect(banner).toHaveCount(0);
  await del();
  await expect(page.getByTestId('doc-panel')).toHaveCount(0);
  await expect(countText(page)).toHaveText('0 documents');
});

test('a conflict on insert (the id exists) shows the banner and keeps the form; closing a changed form asks first', async ({ page }) => {
  await open(page);
  await page.getByTestId('explorer-insert').click();
  await page.getByTestId('doc-insert-id').fill('doc-0052');
  await replaceEditor(page, '{"id":"doc-0052","title":"duplicate"}');
  await page.getByTestId('doc-insert-review').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('doc-conflict')).toContainText('already exists');
  await expect(page.getByTestId('doc-panel')).toBeVisible();
  await expect(page.getByTestId('doc-editor').locator('.cm-content')).toContainText('duplicate');
  // Close with a changed form: a prompt; Cancel keeps the form.
  await page.getByTestId('doc-close').click();
  await expect(page.getByTestId('confirm-dialog').getByRole('heading')).toHaveText('Discard your changes?');
  await page.getByTestId('confirm-cancel').click();
  await expect(page.getByTestId('doc-panel')).toBeVisible();
  await expect(page.getByTestId('doc-editor').locator('.cm-content')).toContainText('duplicate');
  await page.getByTestId('doc-close').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('doc-panel')).toHaveCount(0);
});

test('Escape with unsaved changes asks first; without changes it closes at once', async ({ page }) => {
  await openDoc(page, 'doc-0053');
  // Not editing: Escape closes.
  await page.getByTestId('doc-facts').click();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('doc-panel')).toHaveCount(0);
  await page.getByTestId('doc-open').click();
  await expect(page.getByTestId('doc-facts')).toBeVisible();
  await page.getByTestId('doc-edit').click();
  await page.getByTestId('doc-facts').click();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('doc-panel')).toHaveCount(0); // editing but nothing typed yet: nothing to lose
  await page.getByTestId('doc-open').click();
  await page.getByTestId('doc-edit').click();
  await replaceEditor(page, '{"id":"doc-0053","title":"typed"}');
  await page.getByTestId('doc-facts').click();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('confirm-dialog').getByRole('heading')).toHaveText('Discard your changes?');
  await page.getByTestId('confirm-cancel').click();
  await expect(page.getByTestId('doc-editor').locator('.cm-content')).toContainText('typed');
  await page.getByTestId('doc-close').click();
  await page.getByTestId('confirm-ok').click();
  await expect(page.getByTestId('doc-panel')).toHaveCount(0);
});

test('when the safeguard turns writes off, the explorer shows the read-only banner and offers no Insert, Edit, or Delete', async ({ page }) => {
  // The server answers `write.allowed = false` for `[features] data_explorer_write = false`; the answer is patched here.
  await page.route(/\/docs\/columns/, async (route) => {
    const response = await route.fetch({ headers: { ...route.request().headers(), 'accept-encoding': 'identity' } });
    const body = (await response.json()) as { write: Record<string, unknown> };
    body.write = { allowed: false, reason_code: 'safeguard', reason: 'Data explorer writes are disabled by the administrator (features.data_explorer_write = false).' };
    await route.fulfill({ response, json: body });
  });
  await openDoc(page, 'doc-0054');
  await expect(page.getByTestId('explorer-insert')).toHaveCount(0);
  await expect(page.getByTestId('doc-readonly')).toContainText('disabled by the administrator');
  await expect(page.getByTestId('doc-edit')).toHaveCount(0);
  await expect(page.getByTestId('doc-delete')).toHaveCount(0);
  await expect(page.getByTestId('doc-editor').locator('.cm-content')).toBeVisible();
});

test('at 320 px the page does not scroll sideways and the toolbar stays reachable', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await open(page, 'explorer-orders');
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
  await expect(page.getByTestId('explorer-search')).toBeVisible();
  const box = (await page.getByTestId('explorer-search').boundingBox())!;
  expect(box.x + box.width).toBeLessThanOrEqual(320);
});

for (const scheme of ['light', 'dark'] as const) {
  test(`${scheme} theme: the explorer table and the document panel have no axe violations`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await open(page, 'explorer-orders');
    const scan = async (include: string) => {
      const result = await new AxeBuilder({ page }).withTags(TAGS).include(include).analyze();
      return result.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(' ')).join('; ')}`);
    };
    expect(await scan('main')).toEqual([]);
    await page.getByTestId('doc-open').first().click();
    await expect(page.getByTestId('doc-facts')).toBeVisible();
    await expect(page.getByTestId('doc-editor').locator('.cm-content')).toBeVisible();
    expect(await scan('[data-testid="doc-panel"]')).toEqual([]);
    // The first document holds a long integer and cannot be edited; scan the editing state on an ordinary one.
    await page.getByTestId('doc-close').click();
    await search(page, 'id', 'doc-0020');
    await expect(countText(page)).toHaveText('1 document');
    await page.getByTestId('doc-open').click();
    await expect(page.getByTestId('doc-facts')).toBeVisible();
    await page.getByTestId('doc-edit').click();
    await replaceEditor(page, '{"id":"changed"}');
    await page.getByTestId('doc-save').click();
    await expect(page.getByTestId('doc-diff')).toBeVisible();
    expect(await scan('[data-testid="confirm-dialog"]')).toEqual([]);
  });
}
