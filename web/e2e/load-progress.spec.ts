import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';
import { cards } from './overviewhelpers';

/**
 * The first load of the Overview on a slow cluster: the mock holds `_cat/shards` back for 4 s
 * (APERIO_MOCK_READ_DELAY_MS, set by scripts/e2e.sh for this spec), so the loading text has time
 * to show the elapsed seconds and the stage the server reports. The text must name real stages
 * only, show no percentage, and go away when the matrix arrives.
 */
test('the loading text shows elapsed seconds and the real stage until the first page arrives', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);

  const loading = page.getByTestId('matrix-loading');
  await expect(loading).toBeVisible();
  await expect(loading).toContainText('Loading the shard matrix');

  // The server's stage: the shards are what the build is waiting for; the small sources are in.
  await expect(loading).toContainText('Waiting for Elasticsearch: shards.', { timeout: 3_000 });
  await expect(loading).toContainText('Received:');
  await expect(loading).toContainText('nodes');
  // Elapsed seconds, counted in the browser.
  await expect(loading).toContainText(/… [1-9] s/, { timeout: 4_000 });
  expect(await loading.innerText()).not.toMatch(/%/);

  // The matrix replaces the text.
  await expect(cards(page).first()).toBeVisible({ timeout: 30_000 });
  await expect(loading).toHaveCount(0);

  // Leaving the tab while the watch is stopped and coming back works (the watch is torn down
  // with the component).
  await page.getByRole('link', { name: 'Nodes', exact: true }).click();
  await expect(page).toHaveURL(/\/nodes$/);
  await page.getByRole('link', { name: 'Overview', exact: true }).click();
  await expect(cards(page).first()).toBeVisible({ timeout: 30_000 });

  // The progress route is idle once the build is over.
  const r = await page.request.get(`./api/c/${CLUSTER}/snapshot/progress`);
  expect(r.status()).toBe(200);
  const p = (await r.json()) as { phase: string | null; done: string[]; pending: string[] };
  expect(p.phase).toBeNull();
  expect(p.pending).toEqual([]);
});

/**
 * The loading indicator in the overlay of a table (Indices while `_cat/indices` is held back) must
 * size to its text: "Loading…" stays on one line instead of breaking letter by letter.
 */
test('the loading indicator of the Indices table keeps its text on one line', async ({ page }) => {
  await login(page);
  // Hold the first window back so the table shows its loading overlay.
  await page.route(/\/indices\?/, async (route) => {
    await new Promise((r) => setTimeout(r, 3_000));
    await route.continue();
  });
  await page.goto(`./#/c/${CLUSTER}/indices`);
  const phase = page.getByTestId('progress-phase').and(page.getByText('Loading…', { exact: true }));
  await expect(phase).toHaveText('Loading…');
  const measure = () =>
    phase.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { w: Math.round(r.width), h: Math.round(r.height), lh: parseFloat(getComputedStyle(el).lineHeight) || 20 };
    });
  await expect.poll(async () => (await measure()).w, { timeout: 2_500 }).toBeGreaterThan(50);
  const m = await measure();
  expect(m.h).toBeLessThan(m.lh * 1.6);
});

/**
 * With `prefers-reduced-motion` the mark of the indicator does not pulse (no animation, a steady
 * opacity), in both themes, while the text and the elapsed seconds stay.
 */
for (const scheme of ['light', 'dark'] as const) {
  test(`${scheme} theme: the indicator does not animate with reduced motion`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: scheme });
    await login(page);
    await page.route(/\/indices\?/, async (route) => {
      await new Promise((r) => setTimeout(r, 3_000));
      await route.continue();
    });
    await page.goto(`./#/c/${CLUSTER}/indices`);
    const bar = page.getByTestId('progressbar').first();
    await expect(bar).toBeVisible();
    const names = await bar.evaluate((el) => [...el.querySelectorAll('*'), el].map((n) => getComputedStyle(n)).filter((st) => st.animationName !== 'none' && st.animationIterationCount === 'infinite').map((st) => st.animationName));
    expect(names).toEqual([]);
    await expect(page.getByTestId('progress-phase').first()).toContainText('Loading');
  });
}
