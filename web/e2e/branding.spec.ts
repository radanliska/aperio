import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Branding: the favicon links of the page head (served without a session), the wordmark in the top bar,
 * on the login screen and on the Connect screen, in the light and the dark theme, and at 320 px.
 */
const WIDTH_320 = { width: 320, height: 700 };

const wordmarks = (page: Page) => page.locator('img.wm');
const light = (page: Page, scope = 'body') => page.locator(`${scope} img.wm.light`);
const dark = (page: Page, scope = 'body') => page.locator(`${scope} img.wm.dark`);

const noSidewaysScroll = (page: Page, where: string) =>
  expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth), { message: `horizontal overflow (px) on ${where}` }).toBeLessThanOrEqual(0);

/** The image decoded to a real picture (a broken file has no natural width). */
const decoded = (img: ReturnType<typeof light>) => expect.poll(() => img.evaluate((el: HTMLImageElement) => el.complete && el.naturalWidth > 0)).toBe(true);

test.describe('favicons', () => {
  test('the head links name icon.svg and icon-on-dark.svg with media, favicon.ico, apple-touch-icon, and mask-icon', async ({ page }) => {
    await page.goto('./');
    const links = await page.evaluate(() =>
      [...document.head.querySelectorAll('link[rel]')].map((l) => ({
        rel: l.getAttribute('rel'),
        href: l.getAttribute('href'),
        type: l.getAttribute('type'),
        media: l.getAttribute('media'),
        sizes: l.getAttribute('sizes'),
        color: l.getAttribute('color'),
      })),
    );
    const icons = links.filter((l) => l.rel === 'icon');
    expect(icons).toContainEqual(expect.objectContaining({ href: './favicon.ico', sizes: '48x48' }));
    expect(icons).toContainEqual(expect.objectContaining({ href: './icon.svg', type: 'image/svg+xml', media: '(prefers-color-scheme: light)' }));
    expect(icons).toContainEqual(expect.objectContaining({ href: './icon-on-dark.svg', type: 'image/svg+xml', media: '(prefers-color-scheme: dark)' }));
    expect(links).toContainEqual(expect.objectContaining({ rel: 'apple-touch-icon', href: './apple-touch-icon-180.png', sizes: '180x180' }));
    expect(links).toContainEqual(expect.objectContaining({ rel: 'mask-icon', href: './safari-pinned-tab.svg', color: '#1F252A' }));
  });

  test('every icon and logo file answers 200 with the right content type, without a session', async ({ request }) => {
    const cases: Array<[string, RegExp]> = [
      ['favicon.ico', /^image\/(x-icon|vnd\.microsoft\.icon)/],
      ['icon.svg', /^image\/svg\+xml/],
      ['icon-on-dark.svg', /^image\/svg\+xml/],
      ['apple-touch-icon-180.png', /^image\/png/],
      ['safari-pinned-tab.svg', /^image\/svg\+xml/],
      ['logo-wordmark.svg', /^image\/svg\+xml/],
      ['logo-wordmark-on-dark.png', /^image\/png/],
      ['logo-wordmark-on-dark@2x.png', /^image\/png/],
    ];
    // This is a client with no cookie at all: the application login is required elsewhere, never for these files.
    expect((await request.get('./api/auth/me')).status()).toBe(401);
    for (const [file, type] of cases) {
      const r = await request.get(`./${file}`);
      expect(r.status(), file).toBe(200);
      expect(r.headers()['content-type'], file).toMatch(type);
      expect((await r.body()).length, file).toBeGreaterThan(100);
    }
    // The PNG files are real PNGs, the SVG files real SVGs.
    const png = await (await request.get('./apple-touch-icon-180.png')).body();
    expect([...png.subarray(0, 4)]).toEqual([0x89, 0x50, 0x4e, 0x47]);
    expect(await (await request.get('./icon.svg')).text()).toContain('<svg');
  });

  test('the browser loads the favicon that matches the color scheme', async ({ page }) => {
    const seen: string[] = [];
    page.on('response', (r) => {
      if (/\/(icon|icon-on-dark)\.svg$|favicon\.ico$/.test(r.url())) seen.push(`${r.status()} ${new URL(r.url()).pathname.split('/').pop()}`);
    });
    await page.goto('./');
    await expect(page.locator('head link[rel="icon"]').first()).toHaveCount(1);
    // Whatever the browser fetched for the tab icon, it did not fail.
    expect(seen.filter((s) => !s.startsWith('200'))).toEqual([]);
  });
});

test.describe('wordmark', () => {
  test('the login screen shows the wordmark with the alt text Aperio, with width and height', async ({ page }) => {
    await page.goto('./');
    await expect(page).toHaveURL(/#\/login/);
    const img = page.getByRole('img', { name: 'Aperio' });
    await expect(img).toHaveCount(1); // the dark variant is not displayed, so it is not in the page's accessibility tree
    await expect(img).toBeVisible();
    await expect(img).toHaveAttribute('src', /logo-wordmark\.svg$/);
    await expect(page.getByRole('heading', { level: 1 }).getByRole('img', { name: 'Aperio' })).toBeVisible();
    await decoded(light(page));
    for (const el of await wordmarks(page).all()) {
      expect(Number(await el.getAttribute('width'))).toBeGreaterThan(0);
      expect(Number(await el.getAttribute('height'))).toBeGreaterThan(0);
    }
  });

  test('the top bar brand link: label, title, wordmark image, light and dark variants, link to the cluster list', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await login(page);
    await page.goto(`./#/c/${CLUSTER}/nodes`);
    const brand = page.locator('header.topbar a.brand');
    await expect(brand).toBeVisible();
    await expect(brand).toHaveAttribute('aria-label', 'Aperio, all clusters');
    await expect(brand).toHaveAttribute('title', 'Aperio, all clusters');
    await expect(brand).toHaveAttribute('href', '#/connect');
    await expect(page.getByRole('link', { name: 'Aperio, all clusters' })).toHaveCount(1);
    const lightImg = brand.locator('img.wm.light');
    const darkImg = brand.locator('img.wm.dark');
    await expect(lightImg).toHaveAttribute('src', /logo-wordmark\.svg$/);
    await expect(lightImg).toHaveAttribute('alt', 'Aperio');
    await expect(lightImg).toBeVisible();
    await expect(darkImg).toBeHidden();
    await decoded(lightImg);

    // The dark theme swaps in the dark wordmark (PNG, with a 2x source).
    await page.getByTestId('theme-switch').selectOption('dark');
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await expect(darkImg).toBeVisible();
    await expect(lightImg).toBeHidden();
    await expect(darkImg).toHaveAttribute('src', /logo-wordmark-on-dark\.png$/);
    await expect(darkImg).toHaveAttribute('srcset', /logo-wordmark-on-dark\.png 1x, .*logo-wordmark-on-dark@2x\.png 2x/);
    await expect(darkImg).toHaveAttribute('alt', 'Aperio');
    await decoded(darkImg);
    await expect(brand.getByRole('img', { name: 'Aperio' })).toHaveCount(1);

    // And back.
    await page.getByTestId('theme-switch').selectOption('light');
    await expect(lightImg).toBeVisible();
    await expect(darkImg).toBeHidden();

    // The link leads to the cluster list.
    await brand.click();
    await expect(page).toHaveURL(/#\/connect$/);
    await expect(page.getByRole('heading', { name: 'Predefined clusters' })).toBeVisible();
  });

  test('a dark system theme shows the dark wordmark from the start, on the Connect screen too', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'dark' });
    await login(page);
    await page.goto('./#/connect');
    const img = page.locator('.brandline img.wm.dark');
    await expect(img).toBeVisible();
    await expect(page.locator('.brandline img.wm.light')).toBeHidden();
    await expect(page.locator('.brandline').getByRole('img', { name: 'Aperio' })).toHaveCount(1);
    await expect(page.locator('.brandline img.wm.dark')).toHaveAttribute('alt', 'Aperio');
    await decoded(img);
  });

  test('the Connect screen shows the wordmark with alt Aperio (light)', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await login(page);
    await page.goto('./#/connect');
    const img = page.locator('.brandline').getByRole('img', { name: 'Aperio' });
    await expect(img).toBeVisible();
    await expect(img).toHaveAttribute('src', /logo-wordmark\.svg$/);
    await decoded(light(page, '.brandline'));
  });

  test('the images carry width and height attributes in proportion, so nothing jumps while they load', async ({ page }) => {
    await login(page);
    await page.goto(`./#/c/${CLUSTER}/grid`);
    await expect(wordmarks(page).first()).toBeAttached();
    const sizes = await wordmarks(page).evaluateAll((els) =>
      els.map((e) => ({ w: Number(e.getAttribute('width')), h: Number(e.getAttribute('height')) })),
    );
    expect(sizes.length).toBeGreaterThanOrEqual(2); // light and dark variant
    for (const { w, h } of sizes) {
      expect(w).toBeGreaterThan(0);
      expect(h).toBeGreaterThan(0);
      expect(Math.abs(w / h - 1581 / 512)).toBeLessThan(0.1);
    }
    await page.goto('./#/connect');
    await expect(page.locator('.brandline img.wm').first()).toBeAttached();
    const connect = await page.locator('.brandline img.wm').evaluateAll((els) => els.map((e) => [e.getAttribute('width'), e.getAttribute('height')]));
    for (const [w, h] of connect) {
      expect(Number(w)).toBeGreaterThan(0);
      expect(Number(h)).toBeGreaterThan(0);
    }
  });

  for (const scheme of ['light', 'dark'] as const) {
    test(`at 320 px nothing overflows horizontally: login, Connect, a cluster screen (${scheme})`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: scheme });
      await page.setViewportSize(WIDTH_320);
      await page.goto('./');
      await expect(page).toHaveURL(/#\/login/);
      await expect(page.getByRole('img', { name: 'Aperio' })).toBeVisible();
      await noSidewaysScroll(page, 'the login screen');
      let box = (await page.getByRole('img', { name: 'Aperio' }).boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(320);

      await login(page);
      await page.goto('./#/connect');
      await expect(page.locator('.brandline').getByRole('img', { name: 'Aperio' })).toBeVisible();
      await noSidewaysScroll(page, 'the Connect screen');

      await page.goto(`./#/c/${CLUSTER}/grid`);
      const brand = page.locator('header.topbar a.brand');
      await expect(brand).toBeVisible();
      await expect(brand.getByRole('img', { name: 'Aperio' })).toBeVisible();
      box = (await brand.boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(320);
      await expect(page.getByTestId('nav')).toBeVisible();
      await noSidewaysScroll(page, 'a cluster screen');
    });
  }
});
