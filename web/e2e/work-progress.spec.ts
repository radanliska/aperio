import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * Honest progress of the slow cluster reads. The mock holds back some Elasticsearch paths
 * (APERIO_MOCK_READ_DELAY_MS, set by scripts/e2e.sh for this spec), so the loading state lasts long
 * enough to watch:
 *
 *  - Health check: the checks finish in groups, so the percentage grows in several steps (never
 *    0 then 100), the sweep angle of the logo mark grows with it, and the numbers never go back.
 *  - Force merge advisor: the cluster lists are read in one phase of unequal calls: the bar is
 *    indeterminate (no aria-valuenow, no percent), with the elapsed seconds.
 *
 * Structure checks (role, name, range, decorative mark) stand in for an axe run, which the
 * project does not ship.
 */

interface Sample {
  now: string | null;
  sweep: string | null;
  text: string;
}

/** Records every change of the progress indicator in the page. */
async function record(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const w = window as unknown as { __samples: Sample[] };
    w.__samples = [];
    const take = () => {
      const bar = document.querySelector('[data-testid="progressbar"][role="progressbar"][aria-label^="Progress of"]');
      if (!bar) return;
      const last = w.__samples[w.__samples.length - 1];
      const s = {
        now: bar.getAttribute('aria-valuenow'),
        sweep: bar.getAttribute('data-sweep'),
        text: (bar as HTMLElement).innerText,
      };
      if (!last || last.now !== s.now || last.sweep !== s.sweep || last.text !== s.text) w.__samples.push(s);
    };
    new MutationObserver(take).observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  });
}

const samples = (page: Page) => page.evaluate(() => (window as unknown as { __samples: Sample[] }).__samples);

test('health check: the percentage and the logo sweep grow in several real steps', async ({ page }) => {
  await record(page);
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/health`);
  const bar = page.getByTestId('progressbar').and(page.getByLabel('Progress of the health check', { exact: true }));
  await expect(bar).toBeVisible();

  // The structure of a progress indicator: a named progressbar with a range, the mark decorative.
  await expect(bar).toHaveAttribute('aria-label', 'Progress of the health check');
  await expect(bar).toHaveAttribute('aria-valuemin', '0');
  await expect(bar).toHaveAttribute('aria-valuemax', '100');
  await expect(page.getByTestId('progress-mark')).toHaveAttribute('aria-hidden', 'true');

  await expect(page.getByTestId('health-summary')).toBeVisible({ timeout: 30_000 });
  await expect(bar).toHaveCount(0);

  const all = (await samples(page)).filter((s) => s.now !== null);
  const values = all.map((s) => Number(s.now));
  expect(new Set(values).size, `distinct percentages seen: ${values.join(', ')}`).toBeGreaterThanOrEqual(3);
  expect(values.every((v, i) => i === 0 || v >= values[i - 1]!), `never goes back: ${values.join(', ')}`).toBe(true);
  expect(Math.max(...values)).toBeLessThanOrEqual(100);
  // It does not start at 100: the first value seen is well below it.
  expect(values[0]!).toBeLessThan(100);

  // The sweep angle of the mark follows the percent (3.6 degrees each) and grows with it.
  const angles = all.map((s) => Number(s.sweep));
  expect(angles.every((a, i) => i === 0 || a >= angles[i - 1]!)).toBe(true);
  expect(new Set(angles).size).toBeGreaterThanOrEqual(3);
  for (const s of all) expect(Math.abs(Number(s.sweep) - Number(s.now) * 3.6)).toBeLessThanOrEqual(1.8);
  // The text next to the mark names the phase and the units.
  expect(all.some((s) => /Running the checks/.test(s.text) && /\d+ of \d+ checks/.test(s.text))).toBe(true);
});

test('force merge advisor: one phase of unequal calls is indeterminate, with elapsed seconds and no percent', async ({ page }) => {
  await record(page);
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/forcemerge`);
  const bar = page.getByTestId('progressbar').and(page.getByLabel('Progress of the force merge advice', { exact: true }));
  await expect(bar).toBeVisible();
  await expect(bar).toHaveAttribute('aria-label', 'Progress of the force merge advice');
  // The cluster lists phase: counted calls, no value, no percent.
  await expect(page.getByTestId('progress-phase')).toContainText('Reading the cluster lists', { timeout: 5_000 });
  await expect(bar).not.toHaveAttribute('aria-valuenow', /.*/);
  await expect(page.getByTestId('progress-elapsed')).toHaveText(/^[1-9]\d* s$/, { timeout: 8_000 });
  expect(await bar.innerText()).not.toMatch(/%/);
  await expect(page.getByTestId('fm-refresh')).toBeVisible({ timeout: 30_000 });
  await expect(bar).toHaveCount(0);
  // No sample of the whole load ever carried a value for the indeterminate phase.
  const seen = await samples(page);
  expect(seen.filter((s) => /Reading the cluster lists/.test(s.text)).every((s) => s.now === null)).toBe(true);
});

test('search statistics at 320 px with reduced motion: two counted calls, indeterminate, no horizontal scroll, no looping animation', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await record(page);
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/searchanalysis/indices`);
  const bar = page.getByTestId('progressbar').and(page.getByLabel('Progress of the search statistics', { exact: true }));
  await expect(bar).toBeVisible();
  await expect(bar).toHaveAttribute('aria-label', 'Progress of the search statistics');
  await expect(page.getByTestId('progress-phase')).toContainText('Reading the search statistics');
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
  // Indeterminate with a reduced-motion preference: the mark does not animate.
  expect(await page.getByTestId('progress-mark').evaluate((el) => getComputedStyle(el).animationName)).toBe('none');
  await expect(bar).toHaveCount(0, { timeout: 30_000 });
  const seen = await samples(page);
  expect(seen.length).toBeGreaterThan(0);
  expect(seen.every((s) => s.now === null)).toBe(true);
  // The calls are counted (how many of the two are in depends on what the page's own earlier request had already cached), and no percentage was ever shown.
  expect(seen.some((s) => /[0-2] of 2 requests/.test(s.text)), JSON.stringify(seen.map((s) => s.text))).toBe(true);
  expect(seen.some((s) => /%/.test(s.text))).toBe(false);
});
