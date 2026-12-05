import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, loadedRows, login } from './helpers';

/**
 * Accessibility scan (axe-core, WCAG 2.0 and 2.1 level A and AA, including color contrast) of the
 * loading indicator in both forms, in the light and the dark theme. The top bar with the icon on
 * "Sign out of cluster" is scanned in cluster-auth.spec.ts, where that button exists. The mock holds back some Elasticsearch paths (APERIO_MOCK_READ_DELAY_MS,
 * set by scripts/e2e.sh for this spec), so the indicators stay on screen long enough to scan.
 */

const TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];

async function scan(page: Page, include: string): Promise<string[]> {
  const result = await new AxeBuilder({ page }).withTags(TAGS).include(include).analyze();
  return result.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(' ')).join('; ')}`);
}

for (const scheme of ['light', 'dark'] as const) {
  test(`${scheme} theme: the determinate indicator of the health check has no axe violations`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await login(page);
    await page.goto(`./#/c/${CLUSTER}/health`);
    const bar = page.getByTestId('progressbar').and(page.getByLabel('Progress of the health check', { exact: true }));
    await expect(bar).toBeVisible();
    await expect(bar).toHaveAttribute('aria-valuenow', /\d+/, { timeout: 15_000 });
    expect(await scan(page, '[aria-label="Progress of the health check"]')).toEqual([]);
  });

  test(`${scheme} theme: the top bar with the icon on Sign out has no axe violations`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await login(page);
    const signOut = page.getByRole('button', { name: 'Sign out', exact: true });
    await expect(signOut).toBeVisible();
    // The icon is decorative and the accessible name is unchanged.
    await expect(signOut.locator('svg')).toHaveAttribute('aria-hidden', 'true');
    expect(await scan(page, 'header.topbar')).toEqual([]);
  });

  test(`${scheme} theme: the Nodes table with the Uptime column has no axe violations`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await login(page);
    await page.goto(`./#/c/${CLUSTER}/nodes`);
    const header = page.getByRole('columnheader', { name: /Uptime/ });
    await expect(header).toBeVisible();
    await expect(loadedRows(page).first()).toBeVisible();
    await expect(header).toHaveAttribute('aria-sort', /.*/);
    expect(await scan(page, 'main')).toEqual([]);
  });

  test(`${scheme} theme: the indeterminate indicator of the force merge advisor has no axe violations`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await login(page);
    await page.goto(`./#/c/${CLUSTER}/forcemerge`);
    const bar = page.getByTestId('progressbar').and(page.getByLabel('Progress of the force merge advice', { exact: true }));
    await expect(bar).toBeVisible();
    await expect(bar).not.toHaveAttribute('aria-valuenow', /.*/);
    expect(await scan(page, '[aria-label="Progress of the force merge advice"]')).toEqual([]);
  });
}
