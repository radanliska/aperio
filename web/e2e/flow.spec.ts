import { expect, test } from '@playwright/test';
import { CLUSTER, MIN_INDICES, SCALE_NODES, PASS, USER, counts, loadedRows, login, scroller, waitForRows, goToTab } from './helpers';

test('login, connect, indices (scroll, filter, sort, select), nodes, logout', async ({ page }) => {
  await login(page);

  // Connect screen: predefined clusters, the insecure one is flagged.
  await expect(page).toHaveURL(/#\/connect/);
  await expect(page.getByRole('button', { name: /Mock 50k/ })).toBeVisible();
  await expect(page.getByRole('button', { name: /insecure flag/ }).locator('.badge')).toBeVisible();
  await page.screenshot({ path: 'e2e/screenshots/connect.png' });

  // Manual form: warning appears with the toggle.
  await page.getByLabel('Do not verify the TLS certificate').check();
  await expect(page.getByRole('alert').filter({ hasText: 'Insecure connection' })).toBeVisible();
  await page.screenshot({ path: 'e2e/screenshots/connect-insecure.png' });
  await page.getByLabel('Do not verify the TLS certificate').uncheck();

  // Open the cluster; measure time to first rows.
  const t0 = Date.now();
  await page.locator('button.card', { hasText: new RegExp(`^\\s*Mock 50k\\s+${CLUSTER}`) }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/grid`)); // the Overview is the default tab
  await goToTab(page, 'Indices');
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/indices`));
  await waitForRows(page);
  console.log(`time to first rows (incl. the Overview): ${Date.now() - t0} ms`);

  await expect(page.getByTestId('summary-strip')).toContainText('Indices');
  // 50,000 synthetic indices plus the dated groups and data stream backing indices of the mock
  const total = (await counts(page)).total;
  expect(total).toBeGreaterThanOrEqual(MIN_INDICES);
  expect(total).toBeLessThan(MIN_INDICES * 1.01);
  expect(await loadedRows(page).count()).toBeGreaterThan(10);
  expect(await page.locator('.body [role="row"]').count()).toBeLessThan(80); // virtualized
  await page.screenshot({ path: 'e2e/screenshots/indices.png' });

  // Far offsets.
  for (const ratio of [0.5, 0.99, 0.2]) {
    await scroller(page).evaluate((el, r) => {
      el.scrollTop = (el.scrollHeight - el.clientHeight) * r;
    }, ratio);
    await waitForRows(page);
    await expect.poll(async () => loadedRows(page).count()).toBeGreaterThan(10);
  }
  await page.screenshot({ path: 'e2e/screenshots/indices-scrolled.png' });
  await scroller(page).evaluate((el) => (el.scrollTop = 0));

  // Filter (debounced) and chips.
  await page.getByPlaceholder(/Filter by name/).fill('logs-nginx*');
  await expect.poll(async () => (await counts(page)).matched).toBeLessThan(total);
  await waitForRows(page);
  const nginx = await counts(page);
  expect(nginx.matched).toBeGreaterThan(0);
  const firstName = await loadedRows(page).first().locator('.mono').innerText();
  expect(firstName.startsWith('logs-nginx')).toBe(true);
  await page.getByRole('group', { name: 'Health filter' }).getByRole('button', { name: /green/ }).click();
  await expect.poll(async () => (await counts(page)).matched).toBeLessThanOrEqual(nginx.matched);
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await expect.poll(async () => (await counts(page)).matched).toBe(total);

  // Sort by docs: descending first, then ascending.
  const docsHeader = page.getByRole('columnheader', { name: /Docs/ });
  await docsHeader.getByRole('button').click();
  await expect(docsHeader).toHaveAttribute('aria-sort', 'descending');
  await waitForRows(page);
  await expect.poll(async () => {
    const cells = await loadedRows(page).locator('[role=cell]:nth-child(7)').allInnerTexts();
    const nums = cells.map((t) => Number(t.replace(/,/g, ''))).filter((n) => !Number.isNaN(n));
    return nums.length > 3 && nums.every((n, i) => i === 0 || nums[i - 1]! >= n);
  }).toBe(true);
  await docsHeader.getByRole('button').click();
  await expect(docsHeader).toHaveAttribute('aria-sort', 'ascending');

  // Selection: row, shift range, header, select all matching.
  await page.getByRole('columnheader', { name: /Name/ }).getByRole('button').click();
  await waitForRows(page);
  const boxes = page.locator('.body [role=row] input[type=checkbox]');
  await boxes.nth(1).click();
  await boxes.nth(5).click({ modifiers: ['Shift'] });
  await expect(page.getByTestId('selection-bar')).toContainText('5 selected');
  await page.getByRole('button', { name: /Select all .* matching/ }).click();
  await expect(page.getByTestId('selection-bar')).toContainText(`All ${total.toLocaleString('en-US')} matching indices are selected`);
  await page.screenshot({ path: 'e2e/screenshots/indices-selected-all.png' });
  await page.getByRole('button', { name: 'Clear selection' }).click();
  await expect(page.getByTestId('selection-bar')).toContainText('No indices selected');
  await page.getByLabel('Select visible rows, or clear the selection').check();
  await expect(page.getByTestId('selection-bar')).toContainText('selected');
  await page.getByRole('button', { name: 'Clear selection' }).click();

  // Nodes.
  await page.getByRole('link', { name: 'Nodes', exact: true }).click();
  await expect(page).toHaveURL(/\/nodes$/);
  await expect.poll(async () => (await counts(page)).total).toBe(SCALE_NODES);
  await waitForRows(page);
  await expect(page.locator('.body .pct').first()).toBeVisible();
  await page.screenshot({ path: 'e2e/screenshots/nodes.png' });
  await page.getByPlaceholder(/Filter by name/).fill('*master*');
  await expect.poll(async () => (await counts(page)).matched).toBeLessThan(200);

  // The Cat tab (stage 4) opens with its API picker.
  await goToTab(page, 'Cat');
  await expect(page.getByTestId('cat-api')).toBeVisible();

  // Logout.
  await page.getByRole('button', { name: 'Sign out' }).click();
  await expect(page).toHaveURL(/#\/login/);
});

test('a 401 anywhere returns to login and back to the same page afterwards', async ({ page, context }) => {
  await login(page);
  await page.locator('button.card', { hasText: /Mock 50k/ }).first().click();
  await goToTab(page, 'Indices');
  await waitForRows(page);
  await page.getByRole('link', { name: 'Nodes', exact: true }).click();
  await expect(page).toHaveURL(/\/nodes$/);

  await context.clearCookies();
  // The click removes the button (the app switches to the login screen), which makes Playwright's
  // click() retry forever; dispatching the event avoids waiting for a "completed" click.
  // Firefox can be quicker: a background request may already have hit the 401 and shown the login before the click.
  await page.getByRole('button', { name: 'Refresh now' }).dispatchEvent('click', undefined, { timeout: 3_000 }).catch(() => undefined);
  await expect(page).toHaveURL(/#\/login\?next=/);
  await page.getByLabel('Username').fill(USER);
  await page.getByLabel('Password').fill(PASS);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/nodes$`));
  await waitForRows(page);
});

test('errors are shown, not blank screens', async ({ page }) => {
  await login(page);
  await page.goto('./#/c/does-not-exist/indices');
  await expect(page.getByText(/not available|Request failed|problem/i).first()).toBeVisible();
  await page.screenshot({ path: 'e2e/screenshots/bad-cluster.png' });
});
