import { expect, test } from '@playwright/test';
import { CLUSTER, login } from './helpers';

/**
 * The Planned tab says why a planned move has not started: a reason, the certainty badge, and the
 * controlling setting with its link for the moves on screen, the details in the move panel, and a
 * notice when moves are blocked by an enable setting. Runs against the mock started with
 * `--relocating 0 --planned 300` (scripts/e2e.sh group `relocating-planned-reasons`), whose planned moves
 * are waiting, held back by the rebalance limit, or held back by `cluster.routing.rebalance.enable=none`.
 * The refused explain API has its own spec (`relocating-planned-reasons-denied`).
 */
const why = (page: import('@playwright/test').Page) => page.getByTestId('planned-why');

test('every visible planned move gets a reason, a badge, and the setting; only the window is explained', async ({ page }) => {
  const asked: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/relocations/planned-reasons')) asked.push(decodeURIComponent(new URL(r.url()).searchParams.get('moves') ?? ''));
  });
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/relocating/planned`);
  await expect(page.getByTestId('planned-stats')).toContainText('to move');
  await expect(why(page).first()).toBeVisible();
  // The first rows on screen are answered (the few rows rendered below the window as overscan are not asked about).
  for (let i = 0; i < 10; i++) await expect(why(page).nth(i)).not.toHaveAttribute('data-state', 'loading');

  // A reason in words with its certainty, never a guess presented as a fact.
  const reasons = page.locator('[data-testid="planned-why"][data-state="reason"]');
  expect(await reasons.count()).toBeGreaterThan(5);
  await expect(reasons.first().getByTestId('alloc-certainty')).toBeVisible();
  const codes = new Set(await reasons.evaluateAll((els) => els.map((e) => e.getAttribute('data-code'))));
  expect(codes.has('undesired_waiting')).toBe(true);
  const waiting = page.locator('[data-code="undesired_waiting"]').first();
  await expect(waiting.getByTestId('alloc-certainty')).toHaveAttribute('data-level', 'U4');

  // The controlling setting is a link to the cluster settings editor.
  const link = page.getByTestId('planned-why-setting').first();
  await expect(link).toBeVisible();
  await expect(link).toHaveAttribute('href', /#\/c\/mock\/settings/);

  // The notice names the enable setting that blocks some of the visible moves.
  await expect(page.getByTestId('planned-blocked').first()).toContainText('planned moves in view are blocked by cluster.routing.rebalance.enable=none');

  // At most 30 moves per request, and only the ones in the window (the list has 300).
  expect(asked.length).toBeGreaterThan(0);
  for (const a of asked) expect(a.split(',').length).toBeLessThanOrEqual(30);
  expect(asked.join(',').split(',').length).toBeLessThan(120);

  // The panel carries the full detail: the finding with its fix, and the per-node groups.
  await reasons.first().getByRole('button').click();
  const detail = page.getByTestId('panel-planned-why');
  await expect(detail.getByTestId('alloc-detail')).toBeVisible();
  await expect(detail.getByTestId('alloc-finding').first()).toBeVisible();
  await expect(detail.getByTestId('alloc-groups')).toBeVisible();
});
