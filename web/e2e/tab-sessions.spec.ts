import { expect, test, type BrowserContext, type Page } from '@playwright/test';

/**
 * One signed-in cluster per browser tab. Several pages of ONE browser context share the cookie jar
 * (like tabs of one browser) and have their own sessionStorage. `scripts/e2e.sh --only tab-sessions`
 * starts a server without an application login (`--auth none`) with two clusters that need their own
 * account: Basic A (elastic / changeme) and Basic B (other / otherpass), each on its own mock.
 *
 * What a tab inherits: a tab opened FROM a tab (middle or ctrl click, window.open, a duplicated tab)
 * is signed in to the cluster of its origin tab, and to that one only; a page opened by typing an address is not.
 */
const BASE = process.env['APERIO_E2E_URL'];
test.skip(!BASE, 'run through scripts/e2e.sh --only tab-sessions (needs APERIO_E2E_URL)');
test.use({ baseURL: BASE });

const A_USER = 'elastic';
const A_PASS = 'changeme';
const B_USER = 'other';
const B_PASS = 'otherpass';

const form = (page: Page) => page.getByTestId('cluster-signin');
const note = (page: Page) => page.getByTestId('cluster-signin-note');
const strip = (page: Page) => page.getByTestId('summary-strip');

async function open(page: Page, cluster: string): Promise<void> {
  await page.goto(`./#/c/${cluster}/grid`);
}

async function signIn(page: Page, user: string, pass: string): Promise<void> {
  await form(page).getByLabel('Cluster username', { exact: true }).fill(user);
  await form(page).getByLabel('Cluster password', { exact: true }).fill(pass);
  await form(page).getByRole('button', { name: 'Sign in to cluster', exact: true }).click();
}

/** The cluster's data is on screen and no form was left behind. */
async function expectData(page: Page): Promise<void> {
  await expect(strip(page)).toContainText(/\d[\d,]*\s+Indices/);
  await expect(form(page)).toHaveCount(0);
}

const tabId = (page: Page) => page.evaluate(() => sessionStorage.getItem('ap.tab.id'));
const cookies = async (ctx: BrowserContext) => (await ctx.cookies()).filter((c) => c.name.startsWith('ap_t_'));

/** Opens a new page from a link of `page`, as a user would (the page event fires when the browser opens the tab). */
async function openFromLink(page: Page, how: 'middle' | 'ctrl', label = 'Overview'): Promise<Page> {
  test.skip(
    page.context().browser()?.browserType().name() === 'webkit',
    "Playwright limitation: a middle-click or Ctrl/Cmd-click on a link opens no page in Playwright's WebKit, so the page event never fires.",
  );
  const link = page.getByTestId('nav').getByRole('link', { name: label, exact: true });
  const [fresh] = await Promise.all([
    page.context().waitForEvent('page'),
    link.click(how === 'middle' ? { button: 'middle' } : { modifiers: ['ControlOrMeta'] }),
  ]);
  await fresh.waitForLoadState('domcontentloaded');
  return fresh;
}

/** Tab 1 of a test: signed in to cluster A. */
async function signedInToA(page: Page): Promise<void> {
  await open(page, 'basic-a');
  await expect(form(page)).toBeVisible();
  await signIn(page, A_USER, A_PASS);
  await expectData(page);
  await expect(page.getByTestId('nav')).toBeVisible();
}

test('the sign-in form fits a 320 px window (no sideways scroll) and can be used there', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await open(page, 'basic-a');
  await expect(form(page)).toBeVisible();
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth), { message: 'horizontal overflow (px) of the sign-in form' }).toBeLessThanOrEqual(0);
  const box = (await form(page).boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(320);
  await signIn(page, A_USER, A_PASS);
  await expectData(page);
});

test.describe('a tab opened from a tab', () => {
  for (const how of ['middle', 'ctrl'] as const) {
    test(`a ${how}-click link opens already signed in to the same cluster, without the form, with its own cookie`, async ({ page }) => {
      await signedInToA(page);
      const first = await tabId(page);
      expect(first).toMatch(/^[A-Za-z0-9_-]{16,64}$/);
      const second = await openFromLink(page, how);
      await expect(second).toHaveURL(/#\/c\/basic-a\/grid$/);
      await expectData(second);
      // The handshake gave it an id and a cookie of its own; the origin kept both.
      const secondId = await tabId(second);
      expect(secondId).toMatch(/^[A-Za-z0-9_-]{16,64}$/);
      expect(secondId).not.toBe(first);
      expect(await tabId(page)).toBe(first);
      await expect.poll(async () => (await cookies(page.context())).map((c) => c.name).sort()).toEqual([`ap_t_${first}`, `ap_t_${secondId}`].sort());
      await expect(second.getByTestId('cluster-signout')).toBeVisible();
      // Both keep working independently.
      await second.reload();
      await expectData(second);
      await page.reload();
      await expectData(page);
    });
  }

  test('window.open opens signed in too (the browser copies sessionStorage: the new tab still gets its own id)', async ({ page }) => {
    await signedInToA(page);
    const first = await tabId(page);
    const [second] = await Promise.all([
      page.context().waitForEvent('page'),
      page.evaluate(() => window.open(`${location.pathname}#/c/basic-a/grid`)),
    ]);
    await second.waitForLoadState('domcontentloaded');
    await expectData(second);
    const secondId = await tabId(second);
    expect(secondId).not.toBe(first);
    expect(await tabId(page)).toBe(first);
    await expect.poll(async () => (await cookies(page.context())).length).toBe(2);
  });

  test('switching cluster in the new tab asks for a sign-in; Back to the first cluster asks again, with a note', async ({ page }) => {
    await signedInToA(page);
    const second = await openFromLink(page, 'middle');
    await expectData(second);

    // Cluster B in the new tab: the form (with the note about A); sign in.
    await open(second, 'basic-b');
    await expect(form(second)).toBeVisible();
    await expect(form(second).getByRole('heading')).toContainText('Basic B');
    await expect(note(second)).toHaveText(/^In this tab you are signed in to Basic A\./);
    await expect(strip(second)).toHaveCount(0);
    await signIn(second, B_USER, B_PASS);
    await expectData(second);
    // Still one cookie per tab: the tab's cookie was replaced, not added.
    expect(await cookies(page.context())).toHaveLength(2);

    // Back: cluster A is no longer usable in this tab.
    await second.goBack();
    await expect(second).toHaveURL(/#\/c\/basic-a\/grid$/);
    await expect(form(second)).toBeVisible();
    await expect(form(second).getByRole('heading')).toContainText('Basic A');
    await expect(note(second)).toHaveText(/^In this tab you are signed in to Basic B\. Signing in here signs you out of it in this tab\.$/);
    await expect(strip(second)).toHaveCount(0);
    // The API agrees: this tab's cookie is not good for A.
    const idB = await tabId(second);
    const refused = await second.request.get('./api/c/basic-a/summary', { headers: { 'X-Aperio-Tab': idB ?? '' } });
    expect(refused.status()).toBe(401);
    expect((await refused.json()).error.kind).toBe('cluster_unauthenticated');

    // The first tab is untouched by all of it.
    await page.reload();
    await expectData(page);
    // The refused entry to A did not sign the tab out of B: forward shows B's data without a new sign-in.
    await second.goForward();
    await expect(second).toHaveURL(/#\/c\/basic-b\/grid$/);
    await expectData(second);
  });

  test('a third tab opened from the tab on B inherits only B and has to sign in to A', async ({ page }) => {
    await signedInToA(page); // tab 1: A
    const second = await openFromLink(page, 'middle');
    await expectData(second);
    await open(second, 'basic-b'); // tab 2: B
    await signIn(second, B_USER, B_PASS);
    await expectData(second);

    const third = await openFromLink(second, 'middle');
    await expect(third).toHaveURL(/#\/c\/basic-b\/grid$/);
    await expectData(third);
    await expect.poll(async () => (await cookies(page.context())).length).toBe(3);

    // A is signed in in tab 1, yet the third tab does not get it.
    await open(third, 'basic-a');
    await expect(form(third)).toBeVisible();
    await expect(form(third).getByRole('heading')).toContainText('Basic A');
    await expect(note(third)).toContainText('In this tab you are signed in to Basic B');
    await expect(strip(third)).toHaveCount(0);
    const idThird = await tabId(third);
    const refused = await third.request.get('./api/c/basic-a/summary', { headers: { 'X-Aperio-Tab': idThird ?? '' } });
    expect(refused.status()).toBe(401);
    await expectData(page); // tab 1 is still on A
  });
});

test.describe('a tab that was not opened from a tab', () => {
  test('a typed address shows the sign-in form even right after an interaction in the signed-in tab', async ({ page }) => {
    await signedInToA(page);
    // The interaction in tab 1 is a moment ago; a page opened with a plain goto has no referrer (like a typed address).
    await page.getByTestId('nav').getByRole('link', { name: 'Nodes', exact: true }).click();
    const typed = await page.context().newPage();
    const inheritCalls: string[] = [];
    typed.on('request', (r) => {
      if (r.url().includes('/session/inherit')) inheritCalls.push(r.url());
    });
    await open(typed, 'basic-a');
    expect(await typed.evaluate(() => document.referrer)).toBe('');
    await expect(form(typed)).toBeVisible();
    await expect(form(typed).getByRole('heading')).toContainText('Basic A');
    await expect(strip(typed)).toHaveCount(0);
    await expect(note(typed)).toHaveCount(0);
    expect(inheritCalls).toEqual([]);
    expect(await cookies(page.context())).toHaveLength(1);
    // It signs in normally, and the first tab keeps its own session.
    await signIn(typed, A_USER, A_PASS);
    await expectData(typed);
    expect(await tabId(typed)).not.toBe(await tabId(page));
    await expect.poll(async () => (await cookies(page.context())).length).toBe(2);
    await page.reload();
    await expectData(page);
  });

  test('a link opened from a tab carries a same-origin referrer; a bookmark-like load does not', async ({ page }) => {
    await signedInToA(page);
    const origin = new URL(BASE!).origin;
    for (const how of ['middle', 'ctrl'] as const) {
      const second = await openFromLink(page, how);
      expect(new URL(await second.evaluate(() => document.referrer)).origin, `referrer of a ${how}-click`).toBe(origin);
      await second.close();
    }
    const [viaOpen] = await Promise.all([
      page.context().waitForEvent('page'),
      page.evaluate(() => window.open(`${location.pathname}#/c/basic-a/grid`)),
    ]);
    await viaOpen.waitForLoadState('domcontentloaded');
    expect(new URL(await viaOpen.evaluate(() => document.referrer)).origin, 'referrer of window.open').toBe(origin);
  });
});

test.describe('a duplicated tab', () => {
  test('inherits from the original, then gets its own id', async ({ page }) => {
    await signedInToA(page);
    const original = await tabId(page);
    expect(original).toBeTruthy();

    // A duplicated tab starts with a COPY of the sessionStorage of its origin: the same tab id.
    const dup = await page.context().newPage();
    await dup.addInitScript((id) => {
      if (!sessionStorage.getItem('ap.tab.id')) sessionStorage.setItem('ap.tab.id', id);
    }, original!);
    await open(dup, 'basic-a');
    await expectData(dup);
    await expect.poll(() => tabId(dup)).not.toBe(original);
    const own = await tabId(dup);
    expect(own).toMatch(/^[A-Za-z0-9_-]{16,64}$/);
    // The original kept its id; each tab has its own cookie named after its id.
    expect(await tabId(page)).toBe(original);
    await expect.poll(async () => (await cookies(page.context())).map((c) => c.name).sort()).toEqual([`ap_t_${original}`, `ap_t_${own}`].sort());
    // Neither one touches the other afterwards: sign out in the copy, the original stays signed in.
    await dup.getByTestId('cluster-signout').click();
    await expect(form(dup)).toBeVisible();
    await page.reload();
    await expectData(page);
  });

  test('a duplicate of a tab that is on a cluster inherits only if the URL names that cluster', async ({ page }) => {
    await signedInToA(page);
    const original = await tabId(page);
    const dup = await page.context().newPage();
    await dup.addInitScript((id) => {
      if (!sessionStorage.getItem('ap.tab.id')) sessionStorage.setItem('ap.tab.id', id);
    }, original!);
    await open(dup, 'basic-b'); // the copied id, but another cluster than the origin's
    await expect(form(dup)).toBeVisible();
    await expect(form(dup).getByRole('heading')).toContainText('Basic B');
    await expect(strip(dup)).toHaveCount(0);
  });
});

test.describe('the session of a tab', () => {
  test('a reload keeps the sign-in and the tab id', async ({ page }) => {
    await signedInToA(page);
    const id = await tabId(page);
    await page.reload();
    await expectData(page);
    expect(await tabId(page)).toBe(id);
    await page.reload();
    await expectData(page);
    expect(await cookies(page.context())).toHaveLength(1);
  });

  test('signing out in one tab leaves the other tab signed in', async ({ page }) => {
    await signedInToA(page);
    const second = await openFromLink(page, 'middle');
    await expectData(second);
    await expect.poll(async () => (await cookies(page.context())).length).toBe(2);

    await second.getByTestId('cluster-signout').click();
    await expect(form(second)).toBeVisible();
    await expect.poll(async () => (await cookies(page.context())).length).toBe(1);
    // The first tab still works, also after a reload and a data call.
    await page.reload();
    await expectData(page);
    const own = await tabId(page);
    const ok = await page.request.get('./api/c/basic-a/summary', { headers: { 'X-Aperio-Tab': own ?? '' } });
    expect(ok.status()).toBe(200);
    // The signed-out tab stays signed out after a reload.
    await second.reload();
    await expect(form(second)).toBeVisible();
  });

  test('the cookies are named ap_t_<tab id>, HttpOnly, SameSite Strict, and there is never more than one per tab', async ({ page }) => {
    await signedInToA(page);
    const second = await openFromLink(page, 'ctrl');
    await expectData(second);
    // Sign in to B in the second tab (replaces its cookie) and again to A in the first tab (same cookie name).
    await open(second, 'basic-b');
    await signIn(second, B_USER, B_PASS);
    await expectData(second);
    await open(page, 'basic-b');
    await expect(form(page)).toBeVisible();
    await signIn(page, B_USER, B_PASS);
    await expectData(page);
    await open(page, 'basic-a');
    await expect(form(page)).toBeVisible();
    await signIn(page, A_USER, A_PASS);
    await expectData(page);

    const ids = [await tabId(page), await tabId(second)];
    const jar = await cookies(page.context());
    expect(jar.map((c) => c.name).sort()).toEqual(ids.map((i) => `ap_t_${i}`).sort());
    for (const c of jar) {
      expect(c).toMatchObject({ httpOnly: true, sameSite: 'Strict' });
      expect(c.path).toMatch(/\/api\/$/);
      // An idle lifetime bounds it (it is renewed by every sign-in), so it is neither a forever cookie nor already gone.
      const lifetime = c.expires - Date.now() / 1000;
      expect(lifetime).toBeGreaterThan(60);
      expect(lifetime).toBeLessThan(31 * 24 * 3600);
    }
    // No script can read them, and no password is kept anywhere a script can see.
    for (const p of [page, second]) {
      expect(await p.evaluate(() => document.cookie)).not.toContain('ap_t_');
      const stored = await p.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
      expect(stored).not.toContain(A_PASS);
      expect(stored).not.toContain(B_PASS);
    }
    // The legacy per-cluster cookie names are gone.
    expect((await page.context().cookies()).filter((c) => c.name.startsWith('ap_c_'))).toEqual([]);
  });
});
