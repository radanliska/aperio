import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The Create index screen (backlog item 18) on the mock: name validation with a message per
 * broken rule, shards and replicas, the typed settings rows, the mappings editor with its
 * skeleton menu and a JSON error that blocks the review, copy from an existing index, the template
 * preview and its copy, the "Edit as JSON" round trip (including a body the form cannot show), the
 * review and the create, an error of Elasticsearch shown as it is, the state kept across tabs,
 * light and dark, and a 400 px window. Elements are found by role and data-testid.
 * Any mock with a few hundred indices works (the group in scripts/e2e.sh).
 */

const api = (path: string) => `api/c/${CLUSTER}/${path}`;

async function openCreate(page: Page): Promise<void> {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Create index');
  await expect(page.getByTestId('create-view')).toBeVisible();
}

const name = (page: Page) => page.getByTestId('create-name');
const reviewButton = (page: Page) => page.getByTestId('create-review-open');

/** Replaces the whole text of a CodeMirror editor (paste-like, so nothing auto-closes). */
async function setEditor(page: Page, testid: string, text: string): Promise<void> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  await editor.locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

async function editorText(page: Page, testid: string): Promise<string> {
  const editor = page.getByTestId(testid);
  await expect(editor).toHaveAttribute('data-engine', 'codemirror');
  return editor.locator('.cm-content').innerText();
}

async function pickIndex(page: Page, testid: string, value: string): Promise<void> {
  const input = page.getByTestId(`${testid}-input`);
  await input.fill(value);
  const option = page.getByTestId(`${testid}-option`).filter({ hasText: new RegExp(`^\\s*${value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*$`) });
  await expect(option).toBeVisible();
  await option.click();
  await expect(input).toHaveValue(value);
}

async function existingIndex(page: Page): Promise<string> {
  const res = await page.request.get(api('indices?limit=20&q=logs-*&sort=name'));
  const rows = (await res.json()).rows as { name: string }[];
  expect(rows.length).toBeGreaterThan(0);
  return rows.find((r) => !r.name.startsWith('.'))!.name;
}

async function addSetting(page: Page, key: string): Promise<void> {
  await page.getByTestId('create-setting-add').click();
  const row = page.getByTestId('create-setting-row').last();
  await row.getByTestId('create-setting-key').fill(key);
}

test('the name is checked while typing, one message per broken rule', async ({ page }) => {
  await openCreate(page);
  await expect(page.getByTestId('create-name-msg')).toContainText('Enter a name');
  await expect(reviewButton(page)).toBeDisabled();
  await name(page).fill('Bad Name/x');
  const errors = page.getByTestId('create-name-errors');
  await expect(errors).toContainText('Must be lowercase');
  await expect(errors).toContainText('Contains characters that are not allowed');
  await expect(errors).toContainText('space');
  await expect(name(page)).toHaveAttribute('aria-invalid', 'true');
  await expect(reviewButton(page)).toBeDisabled();
  await name(page).fill('_hidden');
  await expect(errors).toContainText('Must not start with _, - or +');
  await name(page).fill('..');
  await expect(errors).toContainText('Must not be . or ..');
  await name(page).fill('a*');
  await expect(errors).toContainText('A wildcard (*) is not allowed');
  await name(page).fill('x'.repeat(256));
  await expect(errors).toContainText('At most 255 bytes');
  await name(page).fill('ap-e2e-valid');
  await expect(errors).toHaveCount(0);
  await expect(reviewButton(page)).toBeEnabled();
});

test('shards and replicas have limits and may stay empty', async ({ page }) => {
  await openCreate(page);
  await name(page).fill('ap-e2e-counts');
  await expect(page.getByTestId('create-shards')).toHaveAttribute('placeholder', '1');
  await expect(page.getByTestId('create-replicas')).toHaveAttribute('placeholder', '1');
  await page.getByTestId('create-shards').fill('0');
  await expect(page.getByTestId('create-shards-error')).toHaveText('Too low');
  await expect(reviewButton(page)).toBeDisabled();
  await page.getByTestId('create-shards').fill('5000');
  await expect(page.getByTestId('create-shards-error')).toHaveText('Too high');
  await page.getByTestId('create-shards').fill('3');
  await expect(page.getByTestId('create-shards-error')).toHaveText('');
  await page.getByTestId('create-replicas').fill('0');
  await expect(page.getByTestId('create-replicas-error')).toHaveText('');
  await expect(reviewButton(page)).toBeEnabled();
  await page.getByRole('button', { name: 'About shards' }).focus();
  await expect(page.getByRole('tooltip').first()).toContainText('primary shards');
});

test('settings rows get a control that fits the setting and are checked', async ({ page }) => {
  await openCreate(page);
  await name(page).fill('ap-e2e-settings');
  await expect(page.getByTestId('create-settings-empty')).toBeVisible();
  // A duration: free text with a unit check.
  await addSetting(page, 'index.refresh_interval');
  const row = page.getByTestId('create-setting-row').first();
  await row.getByTestId('create-setting-value').fill('fast');
  await expect(row.getByTestId('create-setting-error')).toContainText('Enter a time with a unit');
  await expect(reviewButton(page)).toBeDisabled();
  await row.getByTestId('create-setting-value').fill('5s');
  await expect(row.getByTestId('create-setting-error')).toHaveCount(0);
  await expect(row).toContainText(/= .*5/);
  // A boolean: a switch that starts valid.
  await addSetting(page, 'index.hidden');
  const hidden = page.getByTestId('create-setting-row').nth(1);
  const sw = hidden.getByRole('switch');
  await expect(sw).not.toBeChecked();
  await sw.check();
  await expect(hidden).toContainText('true');
  // An enum: a select.
  await addSetting(page, 'index.codec');
  const codec = page.getByTestId('create-setting-row').nth(2);
  await codec.getByTestId('create-setting-select').selectOption('best_compression');
  // An unknown key is plain text, a read-only key is refused, shards belong to their field.
  await addSetting(page, 'index.my.custom_thing');
  const custom = page.getByTestId('create-setting-row').nth(3);
  await custom.getByTestId('create-setting-value').fill('anything');
  await expect(custom.getByTestId('create-setting-error')).toHaveCount(0);
  await addSetting(page, 'index.uuid');
  const uuid = page.getByTestId('create-setting-row').nth(4);
  await uuid.getByTestId('create-setting-value').fill('x');
  await expect(uuid.getByTestId('create-setting-error')).toContainText('Elasticsearch sets this itself');
  await uuid.getByTestId('create-setting-remove').click();
  await expect(page.getByTestId('create-setting-row')).toHaveCount(4);
  await expect(reviewButton(page)).toBeEnabled();
  // The review shows typed values.
  await reviewButton(page).click();
  const body = JSON.parse(await editorText(page, 'create-review-json'));
  expect(body.settings).toEqual({
    'index.refresh_interval': '5s',
    'index.hidden': true,
    'index.codec': 'best_compression',
    'index.my.custom_thing': 'anything',
  });
});

test('the mappings editor validates while typing and a JSON error blocks the review', async ({ page }) => {
  await openCreate(page);
  await name(page).fill('ap-e2e-mappings');
  await page.getByTestId('create-mapping-template').selectOption('strict');
  const text = await editorText(page, 'create-mappings');
  expect(JSON.parse(text).dynamic).toBe('strict');
  await expect(page.getByTestId('create-mapping-template')).toHaveValue('');
  await expect(page.getByTestId('create-mappings-status')).toHaveAttribute('data-state', 'valid');
  await expect(reviewButton(page)).toBeEnabled();
  await setEditor(page, 'create-mappings', '{"properties": {"a": {"type": "keyword",}}}');
  await expect(page.getByTestId('create-mappings-status')).toHaveAttribute('data-state', 'invalid');
  await expect(page.getByTestId('create-mappings-status')).toContainText(/Line 1, column \d+/);
  await expect(reviewButton(page)).toBeDisabled();
  await expect(page.getByTestId('create-blocked')).toBeVisible();
  await setEditor(page, 'create-mappings', '[1]');
  await expect(page.getByText('The mappings must be a JSON object.')).toBeVisible();
  await expect(reviewButton(page)).toBeDisabled();
  for (const id of ['time_series', 'text_keyword', 'keyword_only', 'date_numeric', 'empty']) {
    await page.getByTestId('create-mapping-template').selectOption(id);
    await expect(page.getByTestId('create-mappings-status')).toHaveAttribute('data-state', 'valid');
  }
  // The time series skeleton asks for index.mode.
  await page.getByTestId('create-mapping-template').selectOption('time_series');
  await expect(page.getByTestId('create-setting-key').first()).toHaveValue('index.mode');
});

test('copy from an existing index loads its definition without the read-only keys', async ({ page }) => {
  await openCreate(page);
  const source = await existingIndex(page);
  await name(page).fill('ap-e2e-copy');
  await page.getByTestId('create-start-index').check();
  await pickIndex(page, 'create-source', source);
  await page.getByTestId('create-copy-load').click();
  await expect(page.getByTestId('create-copy-note')).toContainText(`Copied the settings and mappings of ${source}`);
  await expect(page.getByTestId('create-copy-note')).toContainText('4 settings that Elasticsearch sets itself');
  await expect(page.getByTestId('create-shards')).not.toHaveValue('');
  const keys = await page.getByTestId('create-setting-key').evaluateAll((els) => els.map((e) => (e as HTMLInputElement).value));
  expect(keys.some((k) => /uuid|creation_date|provided_name|version\.created/.test(k))).toBe(false);
  const mappings = JSON.parse(await editorText(page, 'create-mappings'));
  expect(Object.keys(mappings.properties).length).toBeGreaterThan(3);
  // A missing index shows the error of the cluster.
  await page.getByTestId('create-source-input').fill('ap-no-such-index');
  await page.getByTestId('create-copy-load').click();
  await expect(page.getByTestId('create-copy').getByRole('alert')).toBeVisible();
});

test('the template that would apply is shown for the typed name and can be copied', async ({ page }) => {
  await openCreate(page);
  await page.getByTestId('create-start-template').check();
  await expect(page.getByTestId('create-template-state')).toContainText('Type a valid index name');
  await name(page).fill('logs-e2e-template');
  const match = page.getByTestId('create-template-match');
  await expect(match).toContainText('The template mock-logs (priority 200, patterns logs-*) applies to logs-e2e-template');
  await expect(page.getByTestId('create-template-overlap')).toContainText('mock-catchall-low');
  await expect(page.getByTestId('create-template-contents')).toContainText('3 settings, 2 mapped fields, and 1 alias');
  await page.getByTestId('create-template-copy').click();
  await expect(page.getByTestId('create-template-copied')).toBeVisible();
  await expect(page.getByTestId('create-shards')).toHaveValue('2');
  await expect(page.getByTestId('create-replicas')).toHaveValue('1');
  await expect(page.getByTestId('create-alias-name')).toHaveValue('logs-all');
  expect(JSON.parse(await editorText(page, 'create-mappings')).properties['@timestamp'].type).toBe('date');
  // A name no template matches.
  await name(page).fill('nothing-matches-this');
  await expect(page.getByTestId('create-template-none')).toContainText('No index template matches nothing-matches-this');
});

test('Edit as JSON keeps the form and the JSON in step', async ({ page }) => {
  await openCreate(page);
  await name(page).fill('ap-e2e-json');
  await page.getByTestId('create-shards').fill('3');
  await addSetting(page, 'index.refresh_interval');
  await page.getByTestId('create-setting-value').fill('9s');
  await page.getByTestId('create-mapping-template').selectOption('keyword_only');
  await page.getByTestId('create-json-toggle').click();
  const json = JSON.parse(await editorText(page, 'create-json'));
  expect(json.settings).toEqual({ 'index.number_of_shards': 3, 'index.refresh_interval': '9s' });
  expect(json.mappings.properties.status.type).toBe('keyword');
  // JSON that the form can show: back to the form with the edit.
  await setEditor(page, 'create-json', JSON.stringify({ settings: { index: { number_of_shards: 4 }, 'index.refresh_interval': '2s' }, aliases: { 'al-1': { routing: 'r' } } }));
  await page.getByTestId('create-json-toggle').click();
  await expect(page.getByTestId('create-shards')).toHaveValue('4');
  await expect(page.getByTestId('create-setting-value')).toHaveValue('2s');
  await expect(page.getByTestId('create-alias-name')).toHaveValue('al-1');
  await expect(page.getByTestId('create-alias-index-routing')).toHaveValue('r');
  // A setting the form cannot show: a clear message, the JSON stays as typed.
  await page.getByTestId('create-json-toggle').click();
  const weird = JSON.stringify({ settings: { 'index.sort.field': ['a', 'b'] }, mappings: { properties: {} } });
  await setEditor(page, 'create-json', weird);
  await page.getByTestId('create-json-toggle').click();
  await expect(page.getByTestId('create-unfit')).toContainText('contains settings the form cannot show');
  await expect(page.getByTestId('create-unfit')).toContainText('index.sort.field');
  expect(JSON.parse(await editorText(page, 'create-json'))).toEqual(JSON.parse(weird));
  await expect(page.getByTestId('create-json-toggle')).toHaveText('Back to the form');
  // It can still be reviewed and sent as it is.
  await expect(reviewButton(page)).toBeEnabled();
  // Unknown top-level keys are kept but block the review.
  await setEditor(page, 'create-json', '{"settings": {"index.refresh_interval": "1s"}, "other": {"x": 1}}');
  await expect(page.getByTestId('create-json-issue')).toContainText('Remove: other');
  await expect(reviewButton(page)).toBeDisabled();
  await page.getByTestId('create-json-toggle').click();
  await expect(page.getByTestId('create-extra')).toContainText('other');
  await expect(reviewButton(page)).toBeDisabled();
  // Invalid JSON blocks too.
  await page.getByTestId('create-json-toggle').click();
  await setEditor(page, 'create-json', '{"settings": ');
  await expect(page.getByTestId('create-json-status')).toHaveAttribute('data-state', 'invalid');
  await expect(reviewButton(page)).toBeDisabled();
});

test('review, create, the error of Elasticsearch, and the result', async ({ page }) => {
  await openCreate(page);
  const index = 'ap-e2e-created';
  await name(page).fill(index);
  await page.getByTestId('create-shards').fill('2');
  await page.getByTestId('create-replicas').fill('0');
  await page.getByTestId('create-mapping-template').selectOption('text_keyword');
  await page.getByTestId('create-alias-add').click();
  await page.getByTestId('create-alias-name').fill('ap-e2e-created-alias');
  await page.getByTestId('create-alias-write').check();
  await reviewButton(page).click();
  // The review: the exact request, read only, focus on Back.
  await expect(page.getByTestId('create-review-request')).toHaveText(`PUT /${index}`);
  await expect(page.getByTestId('create-review-back')).toBeFocused();
  const body = JSON.parse(await editorText(page, 'create-review-json'));
  expect(body.settings).toEqual({ 'index.number_of_shards': 2, 'index.number_of_replicas': 0 });
  expect(body.mappings.properties.title.type).toBe('text');
  expect(body.aliases).toEqual({ 'ap-e2e-created-alias': { is_write_index: true } });
  // Back keeps the form.
  await page.getByTestId('create-review-back').click();
  await expect(page.getByTestId('create-shards')).toHaveValue('2');
  await reviewButton(page).click();
  await page.getByTestId('create-review-send').click();
  const done = page.getByTestId('create-done');
  await expect(done).toContainText(`Index ${index} was created`);
  await expect(done).toContainText('acknowledged');
  const def = await (await page.request.get(api(`indices/${index}/definition`))).json();
  expect(def.settings['index.number_of_shards']).toBe('2');
  expect(def.mappings.properties.title.type).toBe('text');
  const aliases = await (await page.request.get(api(`indices/${index}/aliases`))).json();
  expect(aliases.aliases[0].alias).toBe('ap-e2e-created-alias');
  // The state is kept across tabs (here: the done screen), and the link opens the new index.
  await goToTab(page, 'Aliases');
  await goToTab(page, 'Create index');
  await expect(page.getByTestId('create-done')).toBeVisible();
  await page.getByTestId('create-open-index').click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/${index}$`));
  await goToTab(page, 'Create index');
  await page.getByTestId('create-another').click();
  await expect(name(page)).toHaveValue('');
  // The same name again: Elasticsearch's own error, shown as it came, the review stays open.
  await name(page).fill(index);
  await reviewButton(page).click();
  await page.getByTestId('create-review-send').click();
  const error = page.getByTestId('create-review-error');
  await expect(error).toContainText('resource_already_exists_exception');
  await expect(error).toContainText('already exists');
  await expect(page.getByTestId('create-review')).toBeVisible();
  await expect(page.getByTestId('create-review-send')).toBeEnabled();
});

test('the form is kept while other tabs are visited, and is not stored', async ({ page }) => {
  await openCreate(page);
  await name(page).fill('ap-e2e-kept');
  await page.getByTestId('create-shards').fill('7');
  await goToTab(page, 'Indices');
  await expect(page.getByTestId('create-view')).toHaveCount(0);
  await goToTab(page, 'Create index');
  await expect(name(page)).toHaveValue('ap-e2e-kept');
  await expect(page.getByTestId('create-shards')).toHaveValue('7');
  const stored = await page.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
  expect(stored).not.toContain('ap-e2e-kept');
  await page.reload();
  await goToTab(page, 'Create index');
  await expect(name(page)).toHaveValue('');
});

test('light and dark themes and a narrow window fit', async ({ page }) => {
  await openCreate(page);
  await name(page).fill('ap-e2e-theme');
  await page.getByTestId('create-setting-add').click();
  await page.getByTestId('create-alias-add').click();
  const lum = (rgb: string) => {
    const [r, g, b] = rgb.match(/\d+/g)!.map(Number) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const bg = () => page.getByTestId('create-view').evaluate((el) => getComputedStyle(document.body).backgroundColor || getComputedStyle(el).backgroundColor);
  await page.emulateMedia({ colorScheme: 'light' });
  await expect.poll(async () => lum(await bg())).toBeGreaterThan(200);
  await page.screenshot({ path: 'e2e/screenshots/create-index-light.png' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await expect.poll(async () => lum(await bg())).toBeLessThan(80);
  await page.screenshot({ path: 'e2e/screenshots/create-index-dark.png' });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 400, height: 800 });
    await expect(page.getByTestId('create-form')).toBeVisible();
    const wide = await page.getByTestId('create-form').evaluate((root) => {
      const out: string[] = [];
      for (const el of root.querySelectorAll('*')) {
        const b = el.getBoundingClientRect();
        if (b.width > 0 && b.right > window.innerWidth + 1 && !el.closest('.cm-scroller')) out.push(`${el.tagName.toLowerCase()} ${Math.round(b.right)}`);
      }
      return out;
    });
    expect(wide, `the form reaches past the window at 400 px (${scheme})`).toEqual([]);
    await page.screenshot({ path: `e2e/screenshots/create-index-narrow-${scheme}.png` });
    await page.setViewportSize({ width: 1440, height: 900 });
  }
});

test('the whole form can be used with the keyboard', async ({ page }) => {
  await openCreate(page);
  await name(page).focus();
  await page.keyboard.type('ap-e2e-keys');
  await page.keyboard.press('Tab'); // the hint button of the name
  await page.keyboard.press('Tab'); // the first "start from" radio
  await expect(page.getByTestId('create-start-none')).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(page.getByTestId('create-start-index')).toBeChecked();
  await page.keyboard.press('ArrowUp');
  await expect(page.getByTestId('create-start-none')).toBeChecked();
  await page.getByTestId('create-json-toggle').focus();
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('create-json')).toBeVisible();
  await page.getByTestId('create-json-toggle').focus();
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('create-shards')).toBeVisible();
  await reviewButton(page).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('create-review-back')).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('create-form')).toBeVisible();
});
