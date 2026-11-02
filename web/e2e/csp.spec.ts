import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login, waitForRows } from './helpers';
import { openGrid, scrollerOf } from './gridhelpers';
import { cards, openMatrix, scrollToSquares } from './overviewhelpers';

/**
 * The built SPA must run under the Content-Security-Policy that ap-server sends
 * (crates/ap-server/src/headers.rs: no 'unsafe-inline', no 'unsafe-eval', everything 'self'):
 * every page of the app is visited and any `securitypolicyviolation` event or CSP console
 * message fails the test. Run it against the production build served by ap-server (not the Vite
 * dev server, whose inline HMR scripts need a different policy).
 */

const violations: string[] = [];

async function watch(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const w = window as unknown as { __csp: string[] };
    w.__csp = [];
    document.addEventListener('securitypolicyviolation', (e) => {
      w.__csp.push(`${e.violatedDirective}: blocked ${e.blockedURI || 'inline'} (${e.sourceFile}:${e.lineNumber})`);
    });
  });
  page.on('console', (m) => {
    const text = m.text();
    if (/content security policy|refused to (apply|load|execute|connect|create|frame)|violates the following/i.test(text)) {
      violations.push(`console ${m.type()}: ${text}`);
    }
  });
  page.on('pageerror', (e) => violations.push(`pageerror: ${e.message}`));
}

async function collect(page: Page): Promise<void> {
  const seen = await page.evaluate(() => (window as unknown as { __csp?: string[] }).__csp ?? []);
  violations.push(...seen.map((s) => `event ${s}`));
}

test('the app runs under the CSP: login, every tab, tooltip, dialogs, event stream', async ({ page, request }) => {
  violations.length = 0;
  await watch(page);

  // The policy is really in force on the document and on API answers.
  const doc = await request.get('./');
  const csp = doc.headers()['content-security-policy'] ?? '';
  expect(csp).toContain("default-src 'self'");
  expect(csp).toContain("script-src 'self'");
  expect(csp).not.toContain('unsafe-inline');
  expect(csp).not.toContain('unsafe-eval');
  expect(doc.headers()['x-frame-options']).toBe('DENY');
  expect(doc.headers()['x-content-type-options']).toBe('nosniff');

  await login(page);

  // Overview, "Shards" view (the default): squares, hover tooltip, the side panel, the index actions menu.
  await openMatrix(page);
  await scrollToSquares(page);
  await page.locator('[data-sq]').first().hover();
  await expect(page.getByTestId('matrix-tooltip')).toBeVisible();
  await page.locator('[data-sq]').first().click();
  await expect(page.getByTestId('shard-panel')).toBeVisible();
  await page.getByRole('button', { name: 'Close panel' }).click();
  await cards(page).first().getByTestId('index-menu-button').click();
  await expect(page.getByTestId('index-menu')).toBeVisible();
  await page.keyboard.press('Escape');

  // Overview, "Density map" view: canvas grid, hover tooltip, zoom.
  await openGrid(page);
  const scroller = scrollerOf(page);
  const box = await scroller.boundingBox();
  if (!box) throw new Error('no grid scroller');
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.move(box.x + box.width / 2 + 7, box.y + box.height / 2 + 5);
  await expect(page.getByTestId('grid-tooltip')).toBeVisible();
  await page.keyboard.down('Control');
  await page.mouse.wheel(0, -400);
  await page.keyboard.up('Control');
  await page.waitForTimeout(300);

  // Indices: virtual list, selection bar, a confirm dialog (not confirmed), index detail.
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);
  const firstRow = page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)').first();
  await firstRow.locator('input[type="checkbox"]').first().check().catch(() => undefined);
  const del = page.getByRole('button', { name: /delete/i }).first();
  if (await del.isVisible().catch(() => false)) {
    await del.click();
    await page.waitForTimeout(200);
    await page.keyboard.press('Escape');
  }
  const name = (await firstRow.locator('.mono').first().innerText()).trim();
  await page.goto(`./#/c/${CLUSTER}/index/${encodeURIComponent(name)}`);
  for (const tab of ['Settings', 'Mappings', 'Stats', 'Shards']) {
    await page.getByRole('tab', { name: tab }).click().catch(() => undefined);
    await page.waitForTimeout(300);
  }

  // Nodes, Cat, cluster settings, Events (opens the SSE stream: connect-src 'self').
  for (const tab of ['nodes', 'cat', 'settings', 'events']) {
    await page.goto(`./#/c/${CLUSTER}/${tab}`);
    await page.waitForTimeout(700);
  }
  await expect(page.getByTestId('stream-state')).toHaveAttribute('data-state', 'live');

  // Dark mode switches CSS custom properties only, but run the pages once more under it.
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await waitForRows(page);

  await collect(page);
  expect(violations, violations.join('\n')).toEqual([]);
});

test('inline script injection and foreign requests are blocked (the policy bites)', async ({ page }) => {
  violations.length = 0;
  await watch(page);
  await page.goto('./');
  const outcome = await page.evaluate(async () => {
    const result: Record<string, unknown> = {};
    // An injected inline script must not run.
    const s = document.createElement('script');
    s.textContent = 'window.__injected = 1';
    document.body.appendChild(s);
    result['script'] = (window as unknown as { __injected?: number }).__injected ?? 'blocked';
    // A request to another origin is refused.
    try {
      await fetch('https://example.com/', { mode: 'no-cors' });
      result['fetch'] = 'allowed';
    } catch {
      result['fetch'] = 'blocked';
    }
    return result;
  });
  expect(outcome).toEqual({ script: 'blocked', fetch: 'blocked' });
  // The browser reported both attempts (the test provoked them).
  await collect(page);
  expect(violations.some((v) => v.includes('script-src'))).toBe(true);
  expect(violations.some((v) => v.includes('connect-src'))).toBe(true);
});

test('the page cannot be framed', async ({ request }) => {
  const r = await request.get('./');
  expect(r.headers()['content-security-policy']).toContain("frame-ancestors 'none'");
  expect(r.headers()['x-frame-options']).toBe('DENY');
});
