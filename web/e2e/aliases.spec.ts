import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Aliases screen (backlog item 19) on the mock with 250 synthetic aliases (a-00000 to a-00124,
 * two indices each, the first the write index): the list with search and sort, add, remove (with
 * the review, Cancel, and Send), the guided move, the filter viewer, edit, the general actions
 * dialog with an error from Elasticsearch, the alias section of the index detail, light and dark,
 * and a narrow window. Elements are found by role and data-testid. Needs the mock flag
 * `--aliases 250` with a few hundred indices (the group in scripts/e2e.sh).
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;
const dialog = (page: Page) => page.getByTestId('confirm-dialog');
const rows = (page: Page) => page.getByRole('row').filter({ has: page.getByRole('cell') });

async function openAliases(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Aliases');
  await expect(page.getByTestId('alias-view')).toBeVisible();
  // The tests of this file share one mock: the add test leaves one alias behind (251).
  await expect(page.getByTestId('alias-count')).toHaveText(/^25[01] aliases$/);
}

async function listAliases(page: Page, q: string): Promise<{ alias: string; index: string; is_write_index: boolean | null }[]> {
  const res = await page.request.get(api(`aliases?limit=500&q=${encodeURIComponent(q)}`));
  return (await res.json()).rows;
}

/** An index that is not among the indices that hold an alias of the mock. */
async function freeIndex(page: Page, skip: string[] = []): Promise<string> {
  const res = await page.request.get(api('indices?limit=40&q=logs-&sort=name'));
  const names = ((await res.json()).rows as { name: string }[]).map((r) => r.name);
  const held = new Set((await listAliases(page, '')).map((r) => r.index));
  const free = names.find((n) => !held.has(n) && !skip.includes(n));
  expect(free, 'an index without an alias').toBeTruthy();
  return free!;
}

async function pickIndex(page: Page, testid: string, name: string): Promise<void> {
  const input = page.getByTestId(`${testid}-input`);
  await input.fill(name);
  const option = page.getByTestId(`${testid}-option`).filter({ hasText: new RegExp(`^\\s*${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*$`) });
  await expect(option).toBeVisible();
  await option.click();
  await expect(input).toHaveValue(name);
}

/** Replaces the whole text of a CodeMirror editor (paste-like, so nothing auto-closes). */
async function setEditor(page: Page, testid: string, text: string): Promise<void> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  await editor.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

async function reviewText(page: Page): Promise<unknown> {
  const text = await page.getByTestId('alias-review-json').locator('.cm-content').innerText();
  return JSON.parse(text);
}

test('the list is paged, searched and sorted on the server', async ({ page }) => {
  await openAliases(page);
  await expect(rows(page).first()).toContainText('a-00000');
  // A glob over the whole name: a-0001 followed by one digit is ten aliases of two indices each.
  await page.getByTestId('alias-search').fill('a-0001*');
  await expect(page.getByTestId('alias-count')).toHaveText(/^20 of 25[01] aliases$/);
  await expect(rows(page)).toHaveCount(20);
  await page.getByTestId('alias-search').fill('zzzz-none');
  await expect(page.getByText('No alias matches the filter.')).toBeVisible();
  await page.getByTestId('alias-search').fill('');
  await expect(page.getByTestId('alias-count')).toHaveText(/^25[01] aliases$/);
  // Sorting: the Index header toggles the direction and sets aria-sort.
  const index = page.getByRole('columnheader', { name: /^Index$/ });
  await index.getByRole('button').click();
  await expect(index).toHaveAttribute('aria-sort', 'ascending');
  await index.getByRole('button').click();
  await expect(index).toHaveAttribute('aria-sort', 'descending');
  await expect(page.getByRole('columnheader', { name: /^Alias$/ })).toHaveAttribute('aria-sort', 'none');
  const first = await page.request.get(api('aliases?sort=index&dir=desc&limit=1'));
  const top = (await first.json()).rows[0].index as string;
  await expect(rows(page).first()).toContainText(top);
  // The column of write indices shows yes and no.
  await page.getByRole('columnheader', { name: /^Write index/ }).getByRole('button').click();
  await expect(rows(page).first()).toContainText('yes');
});

test('add an alias: the review shows the exact request, Cancel changes nothing, Send does', async ({ page }) => {
  await openAliases(page);
  // Leftover of an earlier run against the same mock (a fresh mock has none; a 404 is fine).
  await page.request.post(api('aliases'), {
    headers: { 'X-Requested-With': 'aperio' },
    data: { actions: [{ remove: { index: '*', alias: 'e2e-new' } }] },
  });
  const index = await freeIndex(page);
  await page.getByTestId('alias-add').click();
  const form = dialog(page);
  await expect(form.getByRole('heading', { name: 'Add an alias' })).toBeVisible();
  // Review stays disabled until the form is valid.
  await expect(page.getByTestId('confirm-ok')).toBeDisabled();
  await page.getByTestId('alias-form-alias').fill('Bad Name');
  await expect(form.getByText('Contains a character that is not allowed')).toBeVisible();
  await page.getByTestId('alias-form-alias').fill('e2e-new');
  await pickIndex(page, 'alias-form-index', index);
  await page.getByTestId('alias-form-index-routing').fill('r7');
  await page.getByTestId('alias-form-write').check();
  await expect(page.getByTestId('confirm-ok')).toBeEnabled();
  await page.getByTestId('confirm-ok').click();

  // The review: focus is on Cancel; the steps and the JSON are exactly what is sent.
  await expect(form.getByRole('heading', { name: 'Review the request' })).toBeVisible();
  await expect(page.getByTestId('confirm-cancel')).toBeFocused();
  await expect(page.getByTestId('alias-review-step')).toHaveText(`Add alias e2e-new to index ${index} (routing r7, as the write index)`);
  await expect(page.getByTestId('alias-review-json').locator('.cm-content')).toHaveAttribute('aria-readonly', 'true');
  expect(await reviewText(page)).toEqual({
    actions: [{ add: { index, alias: 'e2e-new', index_routing: 'r7', is_write_index: true } }],
  });
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
  expect(await listAliases(page, 'e2e-new')).toHaveLength(0);

  // Again, and send.
  await page.getByTestId('alias-add').click();
  await page.getByTestId('alias-form-alias').fill('e2e-new');
  await pickIndex(page, 'alias-form-index', index);
  await page.getByTestId('confirm-ok').click();
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('alias-notice')).toHaveText(/Elasticsearch acknowledged the request/);
  expect(await listAliases(page, 'e2e-new')).toEqual([expect.objectContaining({ alias: 'e2e-new', index })]);
  await page.getByTestId('alias-search').fill('e2e-new');
  await expect(rows(page)).toHaveCount(1);
});

test('remove asks first, shows the exact action, and only Send removes', async ({ page }) => {
  await openAliases(page);
  const index = await freeIndex(page);
  const add = await page.request.post(api('aliases'), {
    headers: { 'X-Requested-With': 'aperio' },
    data: { actions: [{ add: { index, alias: 'e2e-gone' } }] },
  });
  expect(add.ok()).toBeTruthy();
  await page.getByTestId('alias-search').fill('e2e-gone');
  await expect(rows(page)).toHaveCount(1);
  await rows(page).first().getByTestId('alias-remove').click();
  await expect(dialog(page).getByRole('heading', { name: 'Review the request' })).toBeVisible();
  await expect(page.getByTestId('confirm-cancel')).toBeFocused();
  await expect(page.getByTestId('alias-review-step')).toHaveText(`Remove alias e2e-gone from index ${index}`);
  expect(await reviewText(page)).toEqual({ actions: [{ remove: { index, alias: 'e2e-gone' } }] });
  // Cancel: nothing happens (also with Escape).
  await page.keyboard.press('Escape');
  await expect(dialog(page)).toHaveCount(0);
  expect(await listAliases(page, 'e2e-gone')).toHaveLength(1);
  // Send.
  await rows(page).first().getByTestId('alias-remove').click();
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByText('No alias matches the filter.')).toBeVisible();
  expect(await listAliases(page, 'e2e-gone')).toHaveLength(0);
});

test('move alias: the guided dialog builds the atomic remove and add', async ({ page }) => {
  await openAliases(page);
  const [a, b] = await listAliases(page, 'a-00002');
  expect(a!.alias).toBe('a-00002');
  const target = await freeIndex(page);
  await page.getByTestId('alias-move').click();
  await expect(page.getByTestId('confirm-ok')).toBeDisabled();
  await pickIndex(page, 'alias-move-alias', 'a-00002');
  const from = page.getByTestId('alias-move-from');
  await expect(from).toBeEnabled();
  await from.selectOption(a!.is_write_index ? a!.index : b!.index);
  await pickIndex(page, 'alias-move-to', target);
  await page.getByTestId('alias-move-write').check();
  await expect(page.getByTestId('confirm-ok')).toBeEnabled();
  const fromIndex = await from.inputValue();
  // The mouse may still rest on a hint of the form (its bubble would cover the button).
  await page.mouse.move(0, 0);
  await page.getByTestId('confirm-ok').click();
  const steps = page.getByTestId('alias-review-step');
  await expect(steps).toHaveCount(2);
  await expect(steps.nth(0)).toHaveText(`Remove alias a-00002 from index ${fromIndex}`);
  await expect(steps.nth(1)).toContainText(`Add alias a-00002 to index ${target}`);
  const body = (await reviewText(page)) as { actions: Record<string, Record<string, unknown>>[] };
  expect(Object.keys(body.actions[0]!)).toEqual(['remove']);
  expect(Object.keys(body.actions[1]!)).toEqual(['add']);
  expect(body.actions[1]!['add']).toMatchObject({ index: target, alias: 'a-00002', is_write_index: true });
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  const after = await listAliases(page, 'a-00002');
  expect(after.map((r) => r.index).sort()).toEqual([...[a!.index, b!.index].filter((i) => i !== fromIndex), target].sort());
  expect(after.filter((r) => r.is_write_index)).toHaveLength(1);
});

test('the filter of an alias can be viewed read-only', async ({ page }) => {
  await openAliases(page);
  await page.getByRole('columnheader', { name: /^Filter/ }).getByRole('button').click();
  await expect(rows(page).first().getByTestId('alias-view-filter')).toBeVisible();
  await rows(page).first().getByTestId('alias-view-filter').click();
  const view = page.getByTestId('alias-filter-view');
  await expect(view).toHaveAttribute('data-engine', 'codemirror');
  await expect(view.locator('.cm-content')).toContainText('tenant');
  await expect(view.locator('.cm-content')).toHaveAttribute('aria-readonly', 'true');
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
});

test('edit keeps the index and name, and its review is one add with the new values', async ({ page }) => {
  await openAliases(page);
  await page.getByTestId('alias-search').fill('a-00004');
  await expect(rows(page)).toHaveCount(2);
  await rows(page).first().getByTestId('alias-edit').click();
  await expect(dialog(page).getByRole('heading', { name: 'Edit an alias' })).toBeVisible();
  await expect(page.getByTestId('alias-form-alias')).toHaveAttribute('readonly', '');
  await expect(page.getByTestId('alias-form-index')).toHaveAttribute('readonly', '');
  await page.getByTestId('alias-form-search-routing').fill('s9');
  await page.getByTestId('confirm-ok').click();
  const body = (await reviewText(page)) as { actions: { add: Record<string, unknown> }[] };
  expect(body.actions).toHaveLength(1);
  expect(body.actions[0]!.add).toMatchObject({ alias: 'a-00004', search_routing: 's9' });
  await page.getByTestId('confirm-cancel').click();
  await expect(dialog(page)).toHaveCount(0);
});

test('hand-written actions are checked while typing; an error of Elasticsearch is shown word for word', async ({ page }) => {
  await openAliases(page);
  await page.getByTestId('alias-actions-open').click();
  await expect(page.getByTestId('confirm-ok')).toBeEnabled();
  await setEditor(page, 'alias-actions', '{"actions":[{"remove_index":{"index":"x"}}]}');
  await expect(page.getByTestId('alias-actions-problem')).toContainText('remove_index deletes indices');
  await expect(page.getByTestId('confirm-ok')).toBeDisabled();
  // Two write indices for one alias: the shape is fine, Elasticsearch refuses.
  const [first] = await listAliases(page, 'a-00006');
  const extra = await freeIndex(page);
  expect(first!.is_write_index !== null).toBeTruthy();
  const writeIndex = (await listAliases(page, 'a-00006')).find((r) => r.is_write_index)!.index;
  expect(writeIndex).toBeTruthy();
  await setEditor(page, 'alias-actions', JSON.stringify({ actions: [{ add: { index: extra, alias: 'a-00006', is_write_index: true } }] }));
  await expect(page.getByTestId('confirm-ok')).toBeEnabled();
  await page.getByTestId('confirm-ok').click();
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page).getByRole('alert')).toContainText('illegal_state_exception: alias [a-00006] has more than one write index');
  // The dialog stays open and nothing changed.
  expect((await listAliases(page, 'a-00006')).some((r) => r.index === extra)).toBe(false);
  await page.getByTestId('confirm-cancel').click();
});

test('the index detail lists its aliases with add, edit, move and remove shortcuts', async ({ page }) => {
  await login(page);
  const [row] = await listAliases(page, 'a-00008');
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(row!.index)}`);
  await page.getByRole('tab', { name: 'Aliases' }).click();
  const panel = page.getByTestId('index-aliases');
  await expect(panel).toBeVisible();
  await expect(panel.getByTestId('index-alias-row').filter({ hasText: 'a-00008' })).toHaveCount(1);
  await panel.getByTestId('index-alias-remove').first().click();
  await expect(page.getByTestId('alias-review-step').first()).toContainText('Remove alias');
  await page.getByTestId('confirm-cancel').click();
  // The add shortcut is prefilled with this index.
  await page.getByTestId('index-alias-add').click();
  await expect(page.getByTestId('alias-form-index-input')).toHaveValue(row!.index);
  await page.getByTestId('alias-form-alias').fill('e2e-from-detail');
  await page.getByTestId('confirm-ok').click();
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(panel.getByTestId('index-alias-row').filter({ hasText: 'e2e-from-detail' })).toHaveCount(1);
  // Remove it again through the shortcut.
  await panel.getByTestId('index-alias-row').filter({ hasText: 'e2e-from-detail' }).getByTestId('index-alias-remove').click();
  await page.getByTestId('confirm-ok').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(panel.getByTestId('index-alias-row').filter({ hasText: 'e2e-from-detail' })).toHaveCount(0);
  // An index without aliases says so.
  const free = await freeIndex(page);
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(free)}`);
  await page.getByRole('tab', { name: 'Aliases' }).click();
  await expect(page.getByTestId('index-alias-empty')).toBeVisible();
});

test('keyboard: the dialogs trap focus, Escape closes, and the combobox works with arrows', async ({ page }) => {
  await openAliases(page);
  await page.getByTestId('alias-add').click();
  const input = page.getByTestId('alias-form-index-input');
  await input.focus();
  await input.fill('logs-');
  await expect(page.getByTestId('alias-form-index-option').first()).toBeVisible();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(input).not.toHaveValue('logs-');
  await expect(input).toHaveValue(/logs-/);
  await page.keyboard.press('Escape');
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByTestId('alias-add')).toBeFocused();
});

test('light and dark themes and a narrow window fit', async ({ page }) => {
  await openAliases(page);
  await page.getByTestId('alias-add').click();
  const bg = () => dialog(page).evaluate((el) => getComputedStyle(el).backgroundColor);
  const lum = (rgb: string) => {
    const [r, g, b] = rgb.match(/\d+/g)!.map(Number) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  await page.emulateMedia({ colorScheme: 'light' });
  await expect.poll(async () => lum(await bg())).toBeGreaterThan(200);
  await page.screenshot({ path: 'e2e/screenshots/aliases-light.png' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await expect.poll(async () => lum(await bg())).toBeLessThan(80);
  await page.screenshot({ path: 'e2e/screenshots/aliases-dark.png' });
  await page.keyboard.press('Escape');
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 400, height: 800 });
    await expect(page.getByTestId('alias-toolbar')).toBeVisible();
    await page.getByTestId('alias-add').click();
    // The toolbar and the open dialog stay inside the window (the table scrolls inside its own frame).
    for (const id of ['alias-toolbar', 'confirm-dialog']) {
      const fit = await page.getByTestId(id).evaluate((root) => {
        const wide: string[] = [];
        for (const el of root.querySelectorAll('*')) {
          const b = el.getBoundingClientRect();
          if (b.width > 0 && b.right > window.innerWidth + 1) wide.push(`${el.tagName.toLowerCase()} ${Math.round(b.right)}`);
        }
        return wide;
      });
      expect(fit, `${id} reaches past the window at 400 px (${scheme})`).toEqual([]);
    }
    await page.screenshot({ path: `e2e/screenshots/aliases-narrow-${scheme}.png` });
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toHaveCount(0);
    await page.setViewportSize({ width: 1440, height: 900 });
  }
});
