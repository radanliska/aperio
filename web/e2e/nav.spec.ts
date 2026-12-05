import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * The grouped top navigation and the quick switcher (backlog item 27). Read only; any mock works.
 */
const group = (page: Page, id: string) => page.getByTestId(`nav-group-${id}`);
const menu = (page: Page) => page.getByRole('menu');
const hashIs = (page: Page, tab: string) => expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/${tab}(/|$)`));

test('first level is flat, groups are click menus with ARIA', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const nav = page.getByTestId('nav');
  for (const name of ['Overview', 'Nodes', 'Settings', 'REST console', 'Events']) {
    await expect(nav.getByRole('link', { name, exact: true })).toBeVisible();
  }
  for (const name of ['Indices', 'Cat', 'Relocating', 'Analysis', 'Aliases', 'Diagnostics']) {
    await expect(nav.getByRole('link', { name, exact: true })).toHaveCount(0);
  }
  const g = group(page, 'data');
  await expect(g).toHaveAttribute('aria-haspopup', 'menu');
  await expect(g).toHaveAttribute('aria-expanded', 'false');
  await g.hover();
  await expect(menu(page)).toHaveCount(0); // click menu, not hover
  await g.click();
  await expect(g).toHaveAttribute('aria-expanded', 'true');
  await expect(menu(page).getByRole('menuitem')).toHaveText([/Aliases/, /Create index/, /Data explorer/, /Data Streams/, /ILM/, /Indices/, /Snapshots/, /Templates/]);
  // A mouse click leaves the focus on the button: no entry is focused, so none looks hovered.
  await expect(g).toBeFocused();
  await expect(menu(page).getByRole('menuitem').nth(5)).not.toBeFocused();
  // opening another group closes the first
  await group(page, 'monitor').click();
  await expect(menu(page)).toHaveCount(1);
  await expect(menu(page).getByRole('menuitem')).toHaveCount(4);
  // outside click closes
  await page.mouse.click(700, 600);
  await expect(menu(page)).toHaveCount(0);
});

test('keyboard: open, move, select, Escape returns focus, Tab closes', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const g = group(page, 'data');
  await g.focus();
  await page.keyboard.press('ArrowDown');
  const items = menu(page).getByRole('menuitem');
  // the menu opens on its default entry (Indices, the sixth of eight)
  await expect(items.nth(5)).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await expect(items.nth(4)).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(items.nth(5)).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(items.nth(6)).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await expect(items.nth(5)).toBeFocused();
  await page.keyboard.press('End');
  await expect(items.nth(7)).toBeFocused();
  await page.keyboard.press('ArrowDown'); // wraps
  await expect(items.nth(0)).toBeFocused();
  await page.keyboard.press('ArrowUp'); // wraps to the last entry
  await expect(items.nth(7)).toBeFocused();
  await page.keyboard.press('Home');
  await expect(items.nth(0)).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(items.nth(1)).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await expect(items.nth(0)).toBeFocused();
  await page.keyboard.press('Home');
  await expect(items.nth(0)).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu(page)).toHaveCount(0);
  await expect(g).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(items.nth(5)).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(menu(page)).toHaveCount(0);
  await g.focus();
  await page.keyboard.press('Space');
  await page.keyboard.press('ArrowDown'); // Indices -> Snapshots
  await page.keyboard.press('ArrowDown'); // Templates
  await page.keyboard.press('Enter');
  await hashIs(page, 'templates');
  await expect(menu(page)).toHaveCount(0);
});

test('the group of the current route is highlighted, also for detail routes', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/cat`);
  await expect(group(page, 'tools')).toHaveClass(/active/);
  await expect(page.getByTestId('nav-current')).toHaveText('Cat');
  await expect(group(page, 'data')).not.toHaveClass(/active/);
  await group(page, 'tools').click();
  await expect(page.getByTestId('nav-item-cat')).toHaveAttribute('aria-current', 'page');
  await page.keyboard.press('Escape');

  await goToTab(page, 'Indices');
  await hashIs(page, 'indices');
  const name = await page.locator('.body [role="row"] a').first().getAttribute('href');
  expect(name).toBeTruthy();
  await page.goto(`./${name}`);
  await hashIs(page, 'index');
  await expect(group(page, 'data')).toHaveClass(/active/);
  await expect(page.getByTestId('nav-current')).toHaveText('Indices');

  await goToTab(page, 'Relocating');
  await expect(group(page, 'monitor')).toHaveClass(/active/);
  await expect(group(page, 'data')).not.toHaveClass(/active/);

  await page.goto(`./#/c/${CLUSTER}/nodes`);
  await expect(page.getByTestId('nav').getByRole('link', { name: 'Nodes', exact: true })).toHaveAttribute('aria-current', 'page');
});

test('entries without a screen show the placeholder', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  // Whichever screens of the "Data" group are still unbuilt are tagged "soon" and open the placeholder;
  // once all are built there is nothing tagged and nothing to open.
  await group(page, 'data').click();
  const unbuilt = menu(page).getByRole('menuitem').filter({ has: page.locator('.tag') });
  if ((await unbuilt.count()) > 0) {
    await unbuilt.first().click();
    await expect(page.getByText('Coming soon')).toBeVisible();
  } else {
    await page.keyboard.press('Escape');
  }
  // ILM is built: it opens its own screen with the status bar.
  await goToTab(page, 'ILM');
  await hashIs(page, 'ilm');
  await expect(page.getByTestId('ilm-status-bar')).toBeVisible();
  // The REST console is built: it opens its own screen, not the placeholder.
  await goToTab(page, 'REST console');
  await hashIs(page, 'console');
  await expect(page.getByTestId('console')).toBeVisible();
  await expect(page.getByText('Coming soon')).toHaveCount(0);
});

test('quick switcher: Ctrl+K, filtering, keyboard, focus return', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  const dialog = page.getByRole('dialog');
  const input = page.getByTestId('switcher-input');
  await page.keyboard.press('Control+k');
  await expect(dialog).toBeVisible();
  await expect(dialog).toHaveAttribute('aria-modal', 'true');
  await expect(input).toBeFocused();
  await expect(page.getByRole('listbox').getByRole('option')).toHaveCount(21); // 20 screens and the debug mode command
  await input.fill('CREATE');
  await expect(page.getByRole('listbox').getByRole('option')).toHaveCount(1);
  await expect(page.getByRole('listbox').getByRole('option').first()).toContainText('Create index');
  await input.fill('tools');
  await expect(page.getByRole('listbox').getByRole('option')).toHaveText([/Analysis/, /Capacity planner/, /Cat/, /Force merge advisor/]);
  await input.fill('ovw'); // subsequence
  await expect(page.getByRole('listbox').getByRole('option').first()).toContainText('Overview');
  await input.fill('zzzz');
  await expect(page.getByRole('listbox').getByRole('option')).toHaveCount(0);
  await page.keyboard.press('Tab');
  await expect(input).toBeFocused();
  await input.fill('');
  await page.keyboard.press('ArrowDown');
  const active = await input.getAttribute('aria-activedescendant');
  await expect(page.locator(`#${active}`)).toHaveAttribute('aria-selected', 'true');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  await page.getByTestId('switcher-open').focus();
  await page.keyboard.press('Enter');
  await expect(dialog).toBeVisible();
  await input.fill('relo');
  await page.keyboard.press('Enter');
  await hashIs(page, 'relocating');
  await expect(dialog).toHaveCount(0);
  await expect(page.getByTestId('switcher-open')).toBeFocused();

  // Ctrl+K also works while a text input has the focus
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await page.getByRole('searchbox').or(page.getByRole('textbox')).first().focus();
  await page.keyboard.press('Control+k');
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Control+k');
  await expect(dialog).toHaveCount(0);
});

for (const scheme of ['light', 'dark'] as const) {
  test(`narrow window: the bar and its menus stay inside the window (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 400, height: 800 });
    await login(page);
    await page.goto(`./#/c/${CLUSTER}/cat`);
    await expect(page.getByTestId('nav')).toBeVisible();
    const navBox = (await page.getByTestId('nav').boundingBox())!;
    expect(navBox.x + navBox.width).toBeLessThanOrEqual(400);
    for (const id of ['data', 'monitor', 'tools']) {
      await group(page, id).click();
      await expect(menu(page)).toBeVisible();
      const box = (await menu(page).boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(400);
      await page.keyboard.press('Escape');
    }
    await page.keyboard.press('Control+k');
    const box = (await page.getByRole('dialog').boundingBox())!;
    expect(box.x + box.width).toBeLessThanOrEqual(400);
    await page.screenshot({ path: `e2e/screenshots/nav-${scheme}-narrow.png` });
  });
}

const SCREENS = ['grid', 'indices', 'nodes', 'relocating', 'cat', 'settings', 'events', 'diagnostics', 'console', 'aliases', 'templates', 'ilm', 'create-index', 'analysis'];
for (const scheme of ['light', 'dark'] as const) {
  for (const width of [400, 320]) {
    test(`narrow window: no horizontal scroll on any main screen (${width}px, ${scheme})`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: scheme });
      await page.setViewportSize({ width, height: 800 });
      await login(page);
      for (const id of SCREENS) {
        await page.goto(`./#/c/${CLUSTER}/${id}`);
        await expect(page.getByTestId('nav')).toBeVisible();
        await page.waitForTimeout(400);
        const w = await page.evaluate(() => {
          const iw = window.innerWidth;
          const wide = [...document.querySelectorAll('body *')]
            .filter((e) => {
              if (e.getBoundingClientRect().right <= iw + 0.5) return false;
              // An element inside a scrolling or clipping box does not widen the page.
              for (let p = e.parentElement; p && p !== document.body; p = p.parentElement) {
                if (getComputedStyle(p).overflowX !== 'visible') return false;
              }
              return true;
            })
            .slice(0, 4)
            .map((e) => `${e.tagName.toLowerCase()}.${String(e.className).slice(0, 40)}@${Math.round(e.getBoundingClientRect().right)}`);
          return { sw: document.documentElement.scrollWidth, iw, wide };
        });
        expect(w.sw, `${id} at ${width}px: ${w.wide.join(' | ')}`).toBeLessThanOrEqual(w.iw);
      }
    });
  }
}
