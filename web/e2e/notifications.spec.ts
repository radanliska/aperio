import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Browser notifications when a long action ends, against the synthetic cluster started with
 * `--relocating 300` (scripts/e2e.sh group `notifications`). The browser context is granted the
 * notification permission and `window.Notification` is replaced by a recording stub before the page
 * loads, so what is checked is the call Aperio makes to the Notification API (title, body, tag, the
 * number of calls), not the way an operating system draws a notification. The mock never ends a
 * relocation by itself, so the end is made by answering the Relocating tab's own request with the
 * real answer of the mock and no active recovery in it.
 */
type Note = { title: string; body: string; tag: string };

declare global {
  interface Window {
    __notes: Note[];
  }
}

test.beforeEach(async ({ context, page }) => {
  await context.grantPermissions(['notifications']);
  await page.addInitScript(() => {
    window.__notes = [];
    class Stub {
      static permission = 'granted';
      static requestPermission(): Promise<string> {
        return Promise.resolve('granted');
      }
      onclick: unknown = null;
      constructor(title: string, options: { body?: string; tag?: string } = {}) {
        window.__notes.push({ title, body: options.body ?? '', tag: options.tag ?? '' });
      }
      close(): void {}
    }
    (window as unknown as { Notification: unknown }).Notification = Stub;
  });
});

const notes = (page: Page) => page.evaluate(() => window.__notes);

async function setHidden(page: Page, hidden: boolean): Promise<void> {
  await page.evaluate((h) => {
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => h });
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (h ? 'hidden' : 'visible') });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

test('the switch is off by default, is remembered, and says what the permission is', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await page.getByTestId('notify-summary').click();
  await expect(page.getByTestId('notify-toggle')).not.toBeChecked();
  await expect(page.getByTestId('notify-status')).toHaveText('Allowed in the browser, switched off here.');
  await page.getByTestId('notify-toggle').check();
  await expect(page.getByTestId('notify-status')).toContainText('Allowed. You are notified');
  await page.reload();
  await page.getByTestId('notify-summary').click();
  await expect(page.getByTestId('notify-toggle')).toBeChecked();
  await page.getByTestId('notify-toggle').uncheck();
  expect(await page.evaluate(() => localStorage.getItem('ap.notifyEnded'))).toBe('false');
});

test('a relocation that ends while the tab is in the background is notified once', async ({ page }) => {
  let ended = false;
  await page.route(/\/api\/c\/[^/]+\/relocations(\?|$)/, async (route) => {
    const res = await route.fetch();
    if (!ended) return route.fulfill({ response: res });
    const body = (await res.json()) as { summary: { relocating: number; other: number }; taken_at: number };
    body.summary.relocating = 0;
    body.summary.other = 0;
    body.taken_at = Date.now();
    return route.fulfill({ response: res, json: body });
  });

  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('reloc-moving')).toHaveText(/^[1-9]/);
  await page.getByTestId('notify-summary').click();
  await page.getByTestId('notify-toggle').check();
  await expect(page.getByTestId('notify-toggle')).toBeChecked();
  await page.getByTestId('notify-summary').click();

  await setHidden(page, true);
  await page.getByLabel('Refresh now').click();
  await expect(page.getByTestId('reloc-moving')).toHaveText(/^[1-9]/);
  expect(await notes(page)).toEqual([]);

  ended = true;
  await page.getByLabel('Refresh now').click();
  await expect(page.getByTestId('reloc-moving')).toHaveText('0');
  const got = await notes(page);
  expect(got).toHaveLength(1);
  expect(got[0]?.title).toBe('Relocation finished');
  expect(got[0]?.body).toMatch(/^Cluster .+: no shard is being recovered any more\.$/);
  expect(got[0]?.tag).toMatch(/^aperio-relocation-/);

  // Another refresh of the same quiet state does not repeat it.
  await page.getByLabel('Refresh now').click();
  await page.waitForTimeout(1500);
  expect(await notes(page)).toHaveLength(1);
});

test('nothing is shown while the switch is off', async ({ page }) => {
  let ended = false;
  await page.route(/\/api\/c\/[^/]+\/relocations(\?|$)/, async (route) => {
    const res = await route.fetch();
    if (!ended) return route.fulfill({ response: res });
    const body = (await res.json()) as { summary: { relocating: number; other: number }; taken_at: number };
    body.summary.relocating = 0;
    body.summary.other = 0;
    body.taken_at = Date.now();
    return route.fulfill({ response: res, json: body });
  });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating`);
  await expect(page.getByTestId('reloc-moving')).toHaveText(/^[1-9]/);
  await setHidden(page, true);
  ended = true;
  await page.getByLabel('Refresh now').click();
  await expect(page.getByTestId('reloc-moving')).toHaveText('0');
  expect(await notes(page)).toEqual([]);
});
