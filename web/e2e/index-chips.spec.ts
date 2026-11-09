import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, counts, login } from './helpers';
import { matrixState, openMatrix } from './overviewhelpers';

/**
 * The exclusive chip groups of the index filter (backlog item 9) on the Overview and the Indices
 * tab, against the 50k index / 200 node mock: one value per group, `started` works, and selecting
 * `close` disables and clears the health and shard-state groups. Read only.
 */
test.describe.configure({ mode: 'serial' });

const health = (page: Page, h: string) => page.getByTestId(`health-chip-${h}`);
const status = (page: Page, s: string) => page.getByTestId(`status-chip-${s}`);
const shard = (page: Page, s: string) => page.getByTestId(`shard-chip-${s}`);
const pressed = (loc: ReturnType<Page['getByTestId']>, on: boolean) => expect(loc).toHaveAttribute('aria-pressed', String(on));
const shot = (page: Page, name: string) => page.screenshot({ path: `e2e/screenshots/${name}.png` });

async function apiTotal(page: Page, params: string): Promise<number> {
  const r = await page.request.get(`./api/c/${CLUSTER}/indices?limit=1&${params}`);
  return ((await r.json()) as { matched: number }).matched;
}

test('Indices tab: health and status are single-select, groups combine with AND', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await expect.poll(async () => (await counts(page)).total).toBeGreaterThan(49_000);

  await health(page, 'green').click();
  await pressed(health(page, 'green'), true);
  await health(page, 'red').click();
  await pressed(health(page, 'green'), false);
  await pressed(health(page, 'red'), true);
  await expect.poll(async () => (await counts(page)).matched).toBe(await apiTotal(page, 'health=red'));

  await status(page, 'open').click();
  await pressed(status(page, 'open'), true);
  await pressed(status(page, 'close'), false);
  await expect.poll(async () => (await counts(page)).matched).toBe(await apiTotal(page, 'health=red&status=open'));

  // clicking the active chip clears it; there is no "Any" chip
  await health(page, 'red').click();
  await pressed(health(page, 'red'), false);
  await expect(page.getByRole('button', { name: /^any$/i })).toHaveCount(0);
  await expect.poll(async () => (await counts(page)).matched).toBe(await apiTotal(page, 'status=open'));

  await shard(page, 'started').click();
  await pressed(shard(page, 'started'), true);
  await expect.poll(async () => (await counts(page)).matched).toBe(await apiTotal(page, 'status=open&shard_state=started'));
  await shard(page, 'unassigned').click();
  await pressed(shard(page, 'started'), false);
  await pressed(shard(page, 'unassigned'), true);
  await expect.poll(async () => (await counts(page)).matched).toBe(await apiTotal(page, 'status=open&shard_state=unassigned'));
  await page.getByTestId('reset-filters').click();
  await pressed(shard(page, 'unassigned'), false);
  await pressed(status(page, 'open'), false);
});

test('close disables and clears the health and shard-state groups, with a hint; open re-enables them', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/indices`);
  await expect.poll(async () => (await counts(page)).total).toBeGreaterThan(49_000);
  await health(page, 'yellow').click();
  await shard(page, 'relocating').click();
  await pressed(health(page, 'yellow'), true);
  await pressed(shard(page, 'relocating'), true);

  await status(page, 'close').click();
  await pressed(status(page, 'close'), true);
  for (const h of ['green', 'yellow', 'red']) {
    await expect(health(page, h)).toBeDisabled();
    await pressed(health(page, h), false);
  }
  for (const s of ['unassigned', 'relocating', 'initializing', 'started']) {
    await expect(shard(page, s)).toBeDisabled();
    await pressed(shard(page, s), false);
  }
  await expect(page.getByTestId('chips-health')).toHaveAttribute('aria-disabled', 'true');
  await expect.poll(async () => (await counts(page)).matched).toBe(await apiTotal(page, 'status=close'));

  // the hint of the disabled group says why
  await page.getByTestId('chips-health').getByTestId('hint').focus();
  await expect(page.getByTestId('hint-text')).toContainText('closed indices: they have no health and no shards');
  await expect(page.getByTestId('hint-text')).toContainText('yellow');
  await shot(page, 'index-chips-closed-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'index-chips-closed-dark');
  await page.emulateMedia({ colorScheme: 'light' });
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('hint-text')).toHaveCount(0);

  // clicking a disabled chip changes nothing
  await health(page, 'red').click({ force: true });
  await pressed(health(page, 'red'), false);

  // none selected: the groups are usable again
  await status(page, 'close').click();
  await expect(health(page, 'red')).toBeEnabled();
  await expect(shard(page, 'started')).toBeEnabled();
  await status(page, 'open').click();
  await health(page, 'red').click();
  await pressed(health(page, 'red'), true);
  await page.getByTestId('reset-filters').click();
});

test('Overview: the same groups, `started` is served, hints explain the overlap', async ({ page }) => {
  await login(page);
  const s0 = await openMatrix(page);
  const total = s0.matched ?? 0;
  await shard(page, 'started').click();
  await pressed(shard(page, 'started'), true);
  await expect.poll(async () => (await matrixState(page)).matched).not.toBe(total);
  const r = await page.request.get(`./api/c/${CLUSTER}/overview?limit=1&shard_state=started`);
  expect(r.status()).toBe(200);
  await expect.poll(async () => (await matrixState(page)).matched).toBe(((await r.json()) as { matched: number }).matched);

  await page.getByTestId('chips-health').getByTestId('hint').hover();
  await expect(page.getByTestId('hint-text')).toContainText('at least one replica shard is unassigned');
  await expect(page.getByTestId('hint-text')).toContainText('at least one primary shard is unassigned');
  await expect(page.getByTestId('hint-text')).toContainText('overlap by design');
  await shot(page, 'index-chips-hint-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'index-chips-hint-dark');
  await page.emulateMedia({ colorScheme: 'light' });
  await page.mouse.move(0, 0);

  await page.getByTestId('chips-shard').getByTestId('hint').focus();
  await expect(page.getByTestId('hint-text')).toContainText('Started: active and serving');
  await status(page, 'close').click();
  await expect(shard(page, 'started')).toBeDisabled();
  await pressed(shard(page, 'started'), false);
  await page.getByTestId('reset-filters').click();
});

test('Overview: "Show only affected indices" sets the three problem states, in both views, in sync with the chips', async ({ page }) => {
  await login(page);
  const s0 = await openMatrix(page);
  const total = s0.matched ?? 0;
  const toggle = page.getByTestId('affected-only');
  const AFFECTED = 'shard_state=unassigned,relocating,initializing';
  const matched = async (params: string) =>
    ((await (await page.request.get(`./api/c/${CLUSTER}/overview?limit=1&${params}`)).json()) as { matched: number }).matched;

  await pressed(toggle, false);
  await toggle.click();
  await pressed(toggle, true);
  for (const s of ['unassigned', 'relocating', 'initializing', 'started']) await pressed(shard(page, s), false);
  const affected = await matched(AFFECTED);
  expect(affected).toBeGreaterThan(0);
  expect(affected).toBeLessThan(total);
  await expect.poll(async () => (await matrixState(page)).matched).toBe(affected);

  // A single chip replaces the toggle; clicking the toggle replaces the chip.
  await shard(page, 'unassigned').click();
  await pressed(toggle, false);
  await pressed(shard(page, 'unassigned'), true);
  await expect.poll(async () => (await matrixState(page)).matched).toBe(await matched('shard_state=unassigned'));
  await toggle.click();
  await pressed(toggle, true);
  await pressed(shard(page, 'unassigned'), false);
  await expect.poll(async () => (await matrixState(page)).matched).toBe(affected);

  // The same filter drives the density map.
  const grid = page.waitForResponse((r) => /\/grid\?/.test(r.url()) && decodeURIComponent(r.url()).includes(AFFECTED) && r.ok());
  await page.getByTestId('view-density').click();
  await grid;
  await pressed(toggle, true);
  await pressed(shard(page, 'unassigned'), false);

  // Clicking the active toggle clears it; Reset filters does too; closed indices disable it.
  await toggle.click();
  await pressed(toggle, false);
  await toggle.click();
  await page.getByTestId('reset-filters').click();
  await pressed(toggle, false);
  await status(page, 'close').click();
  await expect(toggle).toBeDisabled();
  await page.getByTestId('reset-filters').click();
  await expect(toggle).toBeEnabled();
  await page.getByTestId('view-shards').click();
});
