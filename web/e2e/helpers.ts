import { expect, type Page } from '@playwright/test';

export const USER = process.env['APERIO_E2E_USER'] ?? 'elastic';
export const PASS = process.env['APERIO_E2E_PASS'] ?? 'changeme';
/** Smallest index count the scale specs expect (50,000 by default; `scripts/e2e.sh --scale` sets 100,000). */
export const MIN_INDICES = Number(process.env['APERIO_E2E_MIN_INDICES'] ?? '50000');
/** Node count of the scale mock (rows or columns of the matrices are this plus one for "Unassigned"). */
export const SCALE_NODES = Number(process.env['APERIO_E2E_NODES'] ?? '200');
export const CLUSTER = process.env['APERIO_E2E_CLUSTER'] ?? 'mock';

export async function login(page: Page): Promise<void> {
  await page.goto('./');
  await expect(page).toHaveURL(/#\/login/);
  await page.getByLabel('Username').fill(USER);
  await page.getByLabel('Password').fill(PASS);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).not.toHaveURL(/#\/login/);
}

/** Rows that are rendered and loaded (not the "..." placeholder). */
export const loadedRows = (page: Page) => page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)');

export const scroller = (page: Page) => page.locator('.scroller');

export async function waitForRows(page: Page): Promise<void> {
  await expect(loadedRows(page).first()).toBeVisible();
}

/** Number shown in the toolbar, e.g. "1,234 of 50,000 indices" -> {matched: 1234, total: 50000}. Waits while it is blank. */
export async function counts(page: Page): Promise<{ matched: number; total: number }> {
  const re = /(\d+)(?: of (\d+))? (?:indices|nodes)/;
  await expect(page.locator('.count')).toHaveText(re);
  const text = (await page.locator('.count').innerText()).replace(/,/g, '');
  const m = re.exec(text);
  if (!m) throw new Error(`cannot parse count text: "${text}"`);
  const matched = Number(m[1]);
  return { matched, total: m[2] ? Number(m[2]) : matched };
}

/**
 * Opens a cluster screen from the top navigation by its label, as a user would: a first-level
 * link is clicked directly, a screen inside a group is reached through the group's menu.
 */
export async function goToTab(page: Page, label: string): Promise<void> {
  const nav = page.getByTestId('nav');
  await expect(nav).toBeVisible();
  const flat = nav.getByRole('link', { name: label, exact: true });
  if ((await flat.count()) > 0) {
    await flat.click();
    return;
  }
  const groups = nav.locator('[data-testid^="nav-group-"]');
  const n = await groups.count();
  for (let i = 0; i < n; i++) {
    const group = groups.nth(i);
    await group.click();
    const item = page.getByRole('menuitem').filter({ hasText: new RegExp(`^${label}(\\s*soon)?$`) });
    if ((await item.count()) > 0) {
      await item.click();
      return;
    }
    await page.keyboard.press('Escape');
  }
  throw new Error(`no navigation entry named "${label}"`);
}

/** The highlighted state of a screen's entry: a flat link, or the item inside its group menu. */
export async function expectTabCurrent(page: Page, label: string): Promise<void> {
  const flat = page.getByTestId('nav').getByRole('link', { name: label, exact: true });
  await expect(page.getByTestId('nav')).toBeVisible();
  if ((await flat.count()) > 0) {
    await expect(flat).toHaveAttribute('aria-current', 'page');
    return;
  }
  throw new Error(`"${label}" is inside a group; check the group button instead`);
}
