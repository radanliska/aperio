import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The REST console (backlog item 17) on the mock: sending, the pretty response, live validation of
 * the body with line and column, the confirmation of DELETE and _delete_by_query, history and saved
 * requests across a reload, the keyboard shortcut, themes, and a narrow window. Elements are found
 * by role and data-testid. Needs a mock with a few hundred indices (the group in scripts/e2e.sh).
 */

const MIB = 1024 * 1024;

async function openConsole(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'REST console');
  await expect(page.getByTestId('console')).toBeVisible();
}

/** Switches to a request without sending it. */
async function setRequest(page: Page, method: string, path: string): Promise<void> {
  await page.getByTestId('console-method').selectOption(method);
  await page.getByTestId('console-path').fill(path);
}

const body = (page: Page) => page.getByTestId('console-body');
const bodyEditor = (page: Page) => body(page).locator('.cm-content');
const status = (page: Page) => page.getByTestId('console-status');

/** Replaces the whole body text (paste-like, so no bracket auto-closing interferes). */
async function setBody(page: Page, text: string): Promise<void> {
  await expect(body(page)).toHaveAttribute('data-engine', 'codemirror');
  await bodyEditor(page).click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  if (text !== '') await page.keyboard.insertText(text);
}

async function firstIndexName(page: Page): Promise<string> {
  const res = await page.request.get('api/c/' + CLUSTER + '/indices?limit=1&q=logs-');
  const rows = (await res.json()).rows as { name: string }[];
  expect(rows.length).toBeGreaterThan(0);
  return rows[0]!.name;
}

async function indexCount(page: Page, name: string): Promise<number> {
  const res = await page.request.get('api/c/' + CLUSTER + `/indices?limit=5&q=${encodeURIComponent(name)}`);
  return (await res.json()).matched as number;
}

/** Counts the POSTs to the console endpoint made from now on. */
function countConsoleCalls(page: Page): () => number {
  let n = 0;
  page.on('request', (r) => {
    if (r.method() === 'POST' && r.url().includes('/console')) n++;
  });
  return () => n;
}

test('a GET shows the status, time, size, headers, and the pretty-printed JSON', async ({ page }) => {
  await openConsole(page);
  await expect(page.getByTestId('console-path')).toHaveValue('/_cluster/health');
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  await expect(status(page)).toHaveAttribute('data-class', 'ok');
  await expect(page.getByTestId('console-took')).toHaveText(/\d+ ms|\d+\.\d s/);
  await expect(page.getByTestId('console-size')).toHaveText(/\d+ B|\d+\.?\d* KB/);
  await expect(page.getByTestId('console-sent')).toHaveText('GET /_cluster/health');
  const response = page.getByTestId('console-response');
  await expect(response).toHaveAttribute('data-engine', 'codemirror');
  await expect(response).toHaveAttribute('data-mode', 'json');
  // Pretty-printed: one property per line, so the text has several lines.
  await expect(response.locator('.cm-line')).not.toHaveCount(1);
  await expect(response.locator('.cm-content')).toContainText('"cluster_name"');
  await expect(response.locator('.cm-content')).toHaveAttribute('aria-readonly', 'true');
  await page.getByText(/^Headers \(\d+\)$/).click();
  await expect(page.getByTestId('console-headers')).toContainText('x-elastic-product');
  await expect(page.getByTestId('console-headers')).toContainText('application/json');
  // Highlighting is applied: the keys carry a token class.
  await expect(response.locator('.cm-content span').first()).toBeVisible();
});

test('_cat text answers are shown as plain text, an Elasticsearch error status is a result', async ({ page }) => {
  await openConsole(page);
  await setRequest(page, 'GET', '/_cat/indices?v&h=index,health');
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  const response = page.getByTestId('console-response');
  await expect(response).toHaveAttribute('data-mode', 'text');
  await expect(response.locator('.cm-content')).toContainText('index');

  await setRequest(page, 'GET', '/_ap_mock/status/404');
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('404 Not Found');
  await expect(status(page)).toHaveAttribute('data-class', 'client');
  await expect(page.getByTestId('console-response').locator('.cm-content')).toContainText('mock_exception');
  await expect(page.getByTestId('console-error')).toHaveCount(0);

  await setRequest(page, 'GET', '/_ap_mock/status/503');
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveAttribute('data-class', 'server');
});

test('the deprecation warning header is highlighted', async ({ page }) => {
  await openConsole(page);
  await setRequest(page, 'GET', '/_ap_mock/warn');
  await page.getByTestId('console-send').click();
  const warning = page.getByTestId('console-warning');
  await expect(warning).toBeVisible();
  await expect(warning).toContainText('this feature is deprecated');
  await expect(warning.getByRole('listitem')).toHaveCount(2);
});

test('our own errors use the error view, and a HEAD has no body', async ({ page }) => {
  await openConsole(page);
  await setRequest(page, 'GET', '/a/../b');
  await page.getByTestId('console-send').click();
  await expect(page.getByTestId('console-error')).toContainText('..');
  await expect(status(page)).toHaveCount(0);

  await setRequest(page, 'HEAD', '/_cluster/health');
  await expect(page.getByText('A HEAD request has no body.')).toBeVisible();
  await expect(body(page)).toHaveCount(0);
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  await expect(page.getByTestId('console-empty-body')).toBeVisible();
  await expect(page.getByTestId('console-error')).toHaveCount(0);
});

test('invalid JSON is marked while typing with line and column, and blocks the send', async ({ page }) => {
  await openConsole(page);
  const calls = countConsoleCalls(page);
  await setRequest(page, 'POST', '/_search');
  await expect(body(page)).toHaveAttribute('data-engine', 'codemirror');
  const st = page.getByTestId('console-body-status');
  await expect(st).toHaveAttribute('data-state', 'empty');

  // Typed key by key: the error shows up within the debounce, with the position.
  await bodyEditor(page).click();
  await page.keyboard.insertText('{\n"a": 1,\n}');
  await expect(st).toHaveAttribute('data-state', 'invalid');
  await expect(st).toContainText('Line 3, column 1');
  await expect(st).toContainText('trailing comma');
  // The error is marked in the text itself and in the margin.
  await expect(body(page).locator('.cm-lintRange-error').first()).toBeVisible();
  await expect(body(page).locator('.cm-lint-marker-error').first()).toBeVisible();
  await expect(bodyEditor(page)).toHaveAttribute('aria-invalid', 'true');

  // Sending is blocked with a message, and there is no way around it.
  const send = page.getByTestId('console-send');
  await expect(page.getByTestId('console-blocked')).toContainText('line 3, column 1');
  await expect(send).toHaveAttribute('aria-disabled', 'true');
  // aria-disabled keeps the button focusable; Playwright treats it as disabled, so the click is forced.
  await send.click({ force: true });
  await page.keyboard.press('Control+Enter');
  await expect(status(page)).toHaveCount(0);
  expect(calls()).toBe(0);
  await expect(page.getByText(/send anyway/i)).toHaveCount(0);

  // "Go to the error" puts the cursor on it.
  await page.getByTestId('console-body-goto').click();
  await expect(bodyEditor(page)).toBeFocused();

  // Fixing it clears the marker and the message, and the request goes.
  await setBody(page, '{\n  "query": {"match_all": {}}\n}');
  await expect(st).toHaveAttribute('data-state', 'valid');
  await expect(page.getByTestId('console-blocked')).toHaveCount(0);
  await expect(body(page).locator('.cm-lintRange-error')).toHaveCount(0);
  await expect(send).toHaveAttribute('aria-disabled', 'false');
  await send.click();
  await expect(status(page)).toHaveText('200 OK');
  expect(calls()).toBe(1);
});

test('NDJSON bodies are checked line by line and the error names the line', async ({ page }) => {
  await openConsole(page);
  await setRequest(page, 'POST', '/my-index/_bulk');
  await expect(body(page)).toHaveAttribute('data-mode', 'ndjson');
  await expect(body(page)).toHaveAttribute('data-engine', 'codemirror');
  await bodyEditor(page).click();
  await page.keyboard.insertText('{"index":{"_id":"1"}}\n{"message": "ok"}\n{"index":{"_id":"2"}}\n{"message": oops}\n');
  const st = page.getByTestId('console-body-status');
  await expect(st).toHaveAttribute('data-state', 'invalid');
  await expect(st).toContainText('Line 4');
  await expect(page.getByTestId('console-blocked')).toContainText('NDJSON');
  await setBody(page, '{"index":{"_id":"1"}}\n{"message": "ok"}');
  await expect(st).toHaveAttribute('data-state', 'valid');
  await expect(st).toContainText('NDJSON');
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  await expect(page.getByTestId('console-response').locator('.cm-content')).toContainText('"items"');
});

test('DELETE asks first: the dialog shows the request, Cancel and Enter send nothing', async ({ page }) => {
  await openConsole(page);
  const calls = countConsoleCalls(page);
  const name = await firstIndexName(page);
  await setRequest(page, 'DELETE', `/${name}`);
  await page.getByTestId('console-send').click();
  const dialog = page.getByTestId('confirm-dialog');
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId('console-confirm-method')).toHaveText('DELETE');
  await expect(page.getByTestId('console-confirm-path')).toHaveText(`/${name}`);
  // The safe button has the focus, and Enter does not confirm.
  await expect(page.getByTestId('confirm-cancel')).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(dialog).toHaveCount(0);
  await expect(status(page)).toHaveCount(0);
  expect(calls()).toBe(0);
  expect(await indexCount(page, name)).toBe(1);

  // Escape cancels too.
  await page.getByTestId('console-send').click();
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  expect(calls()).toBe(0);

  // An explicit click on the destructive button sends it.
  await page.getByTestId('console-send').click();
  await page.getByTestId('confirm-ok').click();
  await expect(dialog).toHaveCount(0);
  await expect(status(page)).toHaveText('200 OK');
  expect(calls()).toBe(1);
  await expect.poll(() => indexCount(page, name)).toBe(0);
});

test('_delete_by_query asks, with the body preview cut at 600 characters', async ({ page }) => {
  await openConsole(page);
  const calls = countConsoleCalls(page);
  const name = await firstIndexName(page);
  await setRequest(page, 'POST', `/${name}/_delete_by_query?conflicts=proceed`);
  const long = `{"query":{"match":{"message":"${'x'.repeat(900)}"}}}`;
  await setBody(page, long);
  await page.getByTestId('console-send').click();
  await expect(page.getByTestId('confirm-dialog')).toBeVisible();
  await expect(page.getByTestId('console-confirm-reason')).toContainText('_delete_by_query');
  const preview = page.getByTestId('console-confirm-body');
  await expect(preview).toContainText('"match"');
  const shown = (await preview.innerText()).replace(/…$/, '');
  expect(shown.length).toBe(600);
  await expect(page.getByText('The body is cut here')).toBeVisible();
  await page.getByTestId('confirm-cancel').click();
  expect(calls()).toBe(0);

  await page.getByTestId('console-send').click();
  await page.getByTestId('confirm-ok').click();
  await expect(status(page)).toHaveText('200 OK');
  await expect(page.getByTestId('console-response').locator('.cm-content')).toContainText('"deleted"');
  expect(calls()).toBe(1);
  // The body went whole to the server.
  expect(await indexCount(page, name)).toBe(1);
});

test('nothing else is confirmed: a POST that is not a delete goes straight out', async ({ page }) => {
  await openConsole(page);
  const name = await firstIndexName(page);
  await setRequest(page, 'POST', `/${name}/_refresh`);
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  await expect(page.getByTestId('confirm-dialog')).toHaveCount(0);
});

test('Ctrl+Enter sends from the path box and from the editor, once, and DELETE still asks', async ({ page }) => {
  await openConsole(page);
  const calls = countConsoleCalls(page);
  await page.getByTestId('console-path').focus();
  await page.keyboard.press('Control+Enter');
  await expect(status(page)).toHaveText('200 OK');
  expect(calls()).toBe(1);

  await setRequest(page, 'POST', '/_search');
  await setBody(page, '{"size": 1}');
  await page.keyboard.press('Control+Enter');
  await expect(page.getByTestId('console-sent')).toHaveText('POST /_search');
  await expect.poll(calls).toBe(2);
  await expect(page.getByTestId('console-send')).toHaveText('Send');
  // The editor did not insert a line for the shortcut.
  await expect(bodyEditor(page)).toHaveText('{"size": 1}');

  // Enter in the path box also sends.
  await page.getByTestId('console-path').focus();
  await page.keyboard.press('Enter');
  await expect.poll(calls).toBe(3);
  // One request at a time: wait until this one is answered before the next shortcut.
  await expect(page.getByTestId('console-send')).toHaveText('Send');

  // The shortcut goes through the dialog for a DELETE.
  const name = await firstIndexName(page);
  await setRequest(page, 'DELETE', `/${name}`);
  await page.getByTestId('console-path').focus();
  await page.keyboard.press('Control+Enter');
  await expect(page.getByTestId('confirm-dialog')).toBeVisible();
  // ...and pressing it again inside the dialog does not send behind the user's back.
  await page.keyboard.press('Control+Enter');
  await expect(page.getByTestId('confirm-dialog')).toBeVisible();
  expect(calls()).toBe(3);
  expect(await indexCount(page, name)).toBe(1);
  await page.getByTestId('confirm-cancel').click();
});

test('Tab and Escape leave the editor: it does not trap focus', async ({ page }) => {
  await openConsole(page);
  await setRequest(page, 'POST', '/_search');
  await expect(body(page)).toHaveAttribute('data-engine', 'codemirror');
  await bodyEditor(page).click();
  await page.keyboard.press('Tab');
  await expect(bodyEditor(page)).not.toBeFocused();
  await page.keyboard.press('Shift+Tab');
  await expect(bodyEditor(page)).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(bodyEditor(page)).not.toBeFocused();
  // The body text was not changed by the keys.
  await expect(bodyEditor(page)).toHaveText('');
});

test('history and saved requests survive a reload; they can be loaded and removed', async ({ page }) => {
  await openConsole(page);
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  await setRequest(page, 'GET', '/_cat/nodes?v');
  await page.getByTestId('console-send').click();
  await expect(page.getByTestId('console-sent')).toHaveText('GET /_cat/nodes?v');
  await setRequest(page, 'POST', '/_search');
  await setBody(page, '{"size": 2}');
  await page.getByTestId('console-send').click();
  await expect(page.getByTestId('console-sent')).toHaveText('POST /_search');

  const items = page.getByTestId('console-history-item');
  await expect(items).toHaveCount(3);
  await expect(items.first()).toContainText('POST /_search');
  await expect(items.nth(1)).toContainText('/_cat/nodes?v');
  await expect(items.last()).toContainText('/_cluster/health');

  await page.getByTestId('console-save-name').fill('Search two');
  await page.getByTestId('console-save').click();
  await expect(page.getByTestId('console-saved-item')).toHaveCount(1);
  await expect(page.getByTestId('console-saved-item')).toContainText('Search two');

  await page.reload();
  await expect(page.getByTestId('console')).toBeVisible();
  await expect(page.getByTestId('console-history-item')).toHaveCount(3);
  await expect(page.getByTestId('console-history-item').first()).toContainText('POST /_search');
  await expect(page.getByTestId('console-saved-item')).toContainText('Search two');
  // The request that was open comes back too.
  await expect(page.getByTestId('console-path')).toHaveValue('/_search');
  await expect(page.getByTestId('console-method')).toHaveValue('POST');
  await expect(bodyEditor(page)).toHaveText('{"size": 2}');

  // Clicking an entry loads it without sending.
  const calls = countConsoleCalls(page);
  await page.getByTestId('console-history-item').last().click();
  await expect(page.getByTestId('console-path')).toHaveValue('/_cluster/health');
  await expect(page.getByTestId('console-method')).toHaveValue('GET');
  await page.getByTestId('console-saved-item').click();
  await expect(page.getByTestId('console-path')).toHaveValue('/_search');
  await expect(bodyEditor(page)).toHaveText('{"size": 2}');
  expect(calls()).toBe(0);

  // Remove one, then clear all.
  await page.getByTestId('console-history-remove').nth(1).click();
  await expect(page.getByTestId('console-history-item')).toHaveCount(2);
  await page.reload();
  await expect(page.getByTestId('console-history-item')).toHaveCount(2);
  await page.getByTestId('console-history-clear').click();
  await expect(page.getByTestId('console-history-item')).toHaveCount(0);
  await page.reload();
  await expect(page.getByTestId('console-history-item')).toHaveCount(0);
  await expect(page.getByTestId('console-saved-item')).toHaveCount(1);
  await page.getByTestId('console-saved-remove').click();
  await expect(page.getByTestId('console-saved-item')).toHaveCount(0);
  await page.reload();
  await expect(page.getByTestId('console-saved-item')).toHaveCount(0);
});

test('the page works when the browser storage is blocked', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, 'localStorage', {
      get() {
        throw new DOMException('blocked', 'SecurityError');
      },
    });
  });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/console`);
  await expect(page.getByTestId('console')).toBeVisible();
  await expect(page.getByTestId('console-storage-note')).toBeVisible();
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  await expect(page.getByTestId('console-history-item')).toHaveCount(1);
});

test('examples fill the request, and Copy as curl puts no secret on the clipboard', async ({ page, context, browserName }) => {
  test.skip(browserName !== 'chromium', 'Browser limitation: only Chromium can grant the clipboard-read permission, so the copied text cannot be read back.');
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  await openConsole(page);
  await page.getByTestId('console-examples').selectOption({ label: 'GET /_search' });
  await expect(page.getByTestId('console-path')).toHaveValue('/_search');
  await expect(bodyEditor(page)).toContainText('match_all');
  await page.getByTestId('console-copy-curl').click();
  await expect(page.getByTestId('console-copy-note')).toBeVisible();
  const text = await page.evaluate(() => navigator.clipboard.readText());
  expect(text).toMatch(/^curl -u USER: -X GET 'https:\/\/ES_HOST:9200\/_search' -H 'Content-Type: application\/json' -d '/);
  expect(text).toContain('match_all');
  for (const secret of ['changeme', 'elastic', 'Authorization', 'Basic ']) expect(text).not.toContain(secret);

  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  await page.getByTestId('console-copy-response').click();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied).toContain('"hits"');
  expect(copied.split('\n').length).toBeGreaterThan(3);
});

test('a long response is cut at the cap and says so', async ({ page }) => {
  await openConsole(page);
  await setRequest(page, 'GET', `/_ap_mock/size/${9 * MIB}`);
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK', { timeout: 30_000 });
  await expect(page.getByTestId('console-truncated')).toBeVisible();
  await expect(page.getByTestId('console-size')).toHaveText('8.00 MB');
  const response = page.getByTestId('console-response');
  await expect(response).toHaveAttribute('data-mode', 'text');
  await expect(response.locator('.cm-content')).toContainText('xxxxxxxx');
  // The editor only draws what is in view.
  expect(await response.locator('.cm-line').count()).toBeLessThan(500);
});

test('light and dark themes and a narrow window do not break the layout', async ({ page }) => {
  await openConsole(page);
  await page.getByTestId('console-send').click();
  await expect(status(page)).toHaveText('200 OK');
  const editorBg = () =>
    page.getByTestId('console-response').locator('.cm-editor').evaluate((el) => getComputedStyle(el).backgroundColor);
  const keyColor = () =>
    page.getByTestId('console-response').locator('.cm-content span').first().evaluate((el) => getComputedStyle(el).color);

  await page.emulateMedia({ colorScheme: 'light' });
  const light = { bg: await editorBg(), key: await keyColor() };
  await page.screenshot({ path: 'e2e/screenshots/console-light.png' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await expect.poll(editorBg).not.toBe(light.bg);
  const dark = { bg: await editorBg(), key: await keyColor() };
  expect(dark.key).not.toBe(light.key);
  await page.screenshot({ path: 'e2e/screenshots/console-dark.png' });
  // Dark is dark and light is light.
  const lum = (rgb: string) => {
    const [r, g, b] = rgb.match(/\d+/g)!.map(Number) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  expect(lum(dark.bg)).toBeLessThan(80);
  expect(lum(light.bg)).toBeGreaterThan(200);

  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 400, height: 800 });
    await expect(page.getByTestId('console-path')).toBeVisible();
    // The console itself must fit (the shell's top bar has its own width at this size, which is
    // not what is tested here): no element of the console reaches past the window, and the console
    // does not scroll sideways.
    const fit = await page.getByTestId('console').evaluate((root) => {
      const wide: string[] = [];
      for (const el of root.querySelectorAll('*')) {
        const b = el.getBoundingClientRect();
        if (b.width > 0 && b.right > window.innerWidth + 1) wide.push(`${el.tagName.toLowerCase()} ${Math.round(b.right)}`);
      }
      return { wide, scroll: root.scrollWidth - root.clientWidth };
    });
    expect(fit.wide, `elements wider than the window at 400 px (${scheme})`).toEqual([]);
    expect(fit.scroll, `the console scrolls sideways at 400 px (${scheme})`).toBeLessThanOrEqual(0);
    const box = await page.getByTestId('console-body').boundingBox();
    expect(box!.width).toBeLessThanOrEqual(400);
    await page.screenshot({ path: `e2e/screenshots/console-narrow-${scheme}.png`, fullPage: true });
    await page.setViewportSize({ width: 1440, height: 900 });
  }
});

test('the editor loads as its own chunk, not with the main bundle', async ({ page }) => {
  const scripts: string[] = [];
  page.on('response', (r) => {
    if (r.request().resourceType() === 'script') scripts.push(r.url());
  });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await expect(page.getByTestId('nav')).toBeVisible();
  expect(scripts.some((u) => /codeeditor/.test(u))).toBe(false);
  expect(scripts.some((u) => /ConsoleView/.test(u))).toBe(false);
  await goToTab(page, 'REST console');
  await expect(page.getByTestId('console-body')).toHaveAttribute('data-engine', 'codemirror');
  expect(scripts.some((u) => /codeeditor/.test(u))).toBe(true);
});

test('the editor chunk failing to load leaves a working text area with the same validation', async ({ page }) => {
  await page.route(/codeeditor.*\.js/, (route) => route.abort());
  await openConsole(page);
  await setRequest(page, 'POST', '/_search');
  const area = page.getByTestId('console-body-textarea');
  await expect(area).toBeVisible();
  await expect(body(page)).toHaveAttribute('data-engine', 'textarea');
  await area.fill('{"a": }');
  const st = page.getByTestId('console-body-status');
  await expect(st).toHaveAttribute('data-state', 'invalid');
  await expect(st).toContainText('Line 1, column 7');
  await area.fill('{"query": {"match_all": {}}}');
  await expect(st).toHaveAttribute('data-state', 'valid');
  await area.press('Control+Enter');
  await expect(status(page)).toHaveText('200 OK');
});

test('no Content-Security-Policy violation from the editor', async ({ page }) => {
  const violations: string[] = [];
  await page.addInitScript(() => {
    document.addEventListener('securitypolicyviolation', (e) => {
      (window as unknown as { __csp: string[] }).__csp ??= [];
      (window as unknown as { __csp: string[] }).__csp.push(`${e.violatedDirective}: ${e.blockedURI}`);
    });
  });
  page.on('console', (m) => {
    if (/content security policy|refused to (apply|load|execute)/i.test(m.text())) violations.push(m.text());
  });
  await openConsole(page);
  await setRequest(page, 'POST', '/_search');
  await setBody(page, '{"a": }');
  await expect(page.getByTestId('console-body-status')).toHaveAttribute('data-state', 'invalid');
  await page.getByTestId('console-body').locator('.cm-lintRange-error').first().hover();
  await page.getByTestId('console-send').click({ force: true });
  violations.push(...(await page.evaluate(() => (window as unknown as { __csp?: string[] }).__csp ?? [])));
  expect(violations).toEqual([]);
});
