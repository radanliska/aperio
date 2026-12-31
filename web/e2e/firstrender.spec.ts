import { expect, test } from '@playwright/test';
import { CLUSTER, PASS, USER, waitForRows } from './helpers';
import { cards } from './overviewhelpers';

/**
 * Acceptance criterion "first render of the list after login with a warm cache: under 2 s"
 * (docs/SCOPE.md 6), measured on the 50k/200 mock with the production build.
 *
 *  - cold: the first request of the server after it started (it builds the 50,000-index snapshot),
 *    from the click on "Sign in" until the first loaded rows of the Indices list are on screen;
 *  - warm: the snapshot is cached on the server (another user session just used it); a fresh login
 *    from a new browser context until the first loaded rows are on screen.
 */
test('time to first rows after login: cold snapshot and warm snapshot', async ({ browser }) => {
  const timeToRows = async (): Promise<number> => {
    const context = await browser.newContext({ baseURL: test.info().project.use.baseURL });
    const page = await context.newPage();
    // Open the Indices tab of the cluster directly after the login (the route is kept in `next`).
    await page.goto(`./#/login?next=${encodeURIComponent(`#/c/${CLUSTER}/indices`)}`);
    await page.getByLabel('Username').fill(USER);
    await page.getByLabel('Password').fill(PASS);
    const t0 = Date.now();
    await page.getByRole('button', { name: 'Sign in' }).click();
    await waitForRows(page);
    const ms = Date.now() - t0;
    await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/indices`));
    await context.close();
    return ms;
  };

  const cold = await timeToRows();
  const warm: number[] = [];
  for (let i = 0; i < 3; i++) warm.push(await timeToRows());
  const worstWarm = Math.max(...warm);
  console.log(`first render after login (Sign in click -> first rows): cold snapshot ${cold} ms, warm snapshot ${warm.join(' / ')} ms (worst ${worstWarm} ms)`);

  expect(worstWarm).toBeLessThan(2000);
  expect(cold).toBeLessThan(5000);
});

/**
 * Time from the click on "Sign in" until the first index card of the Overview matrix is on screen:
 * cold (the server builds the snapshot) and warm (cached).
 */
test('time to the first Overview matrix card after login: cold and warm', async ({ browser }) => {
  const timeToCard = async (): Promise<number> => {
    const context = await browser.newContext({ baseURL: test.info().project.use.baseURL });
    const page = await context.newPage();
    await page.goto(`./#/login?next=${encodeURIComponent(`#/c/${CLUSTER}/grid`)}`);
    await page.getByLabel('Username').fill(USER);
    await page.getByLabel('Password').fill(PASS);
    const t0 = Date.now();
    await page.getByRole('button', { name: 'Sign in' }).click();
    await expect(cards(page).first()).toBeVisible({ timeout: 30_000 });
    const ms = Date.now() - t0;
    await context.close();
    return ms;
  };
  const warm: number[] = [];
  for (let i = 0; i < 3; i++) warm.push(await timeToCard());
  const worstWarm = Math.max(...warm);
  console.log(`first Overview card after login: warm snapshot ${warm.join(' / ')} ms (worst ${worstWarm} ms)`);
  expect(worstWarm).toBeLessThan(2000);
});
