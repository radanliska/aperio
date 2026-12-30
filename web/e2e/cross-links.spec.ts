import { expect, test } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

/**
 * Cross-links: a name in a table opens the detail of that item (plain links, so Back works).
 * The mock gives the backing indices of a data stream no ILM policy, so the detail response is
 * patched to name a policy the mock has (`ap-hot-warm-delete`), the way a cluster would.
 */
const POLICY = 'ap-hot-warm-delete';

async function openFirstStream(page: import('@playwright/test').Page): Promise<void> {
  await login(page);
  await page.route(/\/data-streams\/[^/?]+(\?.*)?$/, async (route) => {
    try {
      const response = await route.fetch();
      const body = (await response.json()) as { backing?: Array<{ ilm_policy: string | null }> };
      for (const b of body.backing ?? []) b.ilm_policy = POLICY;
      await route.fulfill({ status: response.status(), contentType: 'application/json', body: JSON.stringify(body) });
    } catch {
      // The page moved on (the test navigates away) while the request was in flight.
    }
  });
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  await page.getByTestId('ds-open').first().click();
  await expect(page.getByTestId('ds-detail')).toBeVisible();
}

test('the ILM policy of a backing index opens that policy, and Back returns to the data stream', async ({ page }) => {
  await openFirstStream(page);
  const link = page.getByTestId('ds-policy-link').first();
  await expect(link).toHaveText(POLICY);
  await expect(link).toHaveAttribute('href', new RegExp(`#/c/${CLUSTER}/ilm/view%3A${POLICY}$`));
  await link.click();
  await expect(page.getByTestId('confirm-dialog')).toBeVisible();
  await expect(page.getByTestId('confirm-dialog')).toContainText(POLICY);
  await expect(page.getByTestId('ilm-phase-view')).toBeVisible();
  await page.getByRole('button', { name: 'Close' }).first().click();
  // Closing the policy returns the route to the plain Policies tab, replacing the entry.
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/ilm$`));
  await page.goBack();
  await expect(page.getByTestId('ds-detail')).toBeVisible();
});

test('the index name of a backing index opens the index detail', async ({ page }) => {
  await openFirstStream(page);
  const link = page.getByTestId('ds-index-link').first();
  const name = await link.innerText();
  await expect(link).toHaveAttribute('href', new RegExp(`#/c/${CLUSTER}/index/${encodeURIComponent(name)}$`));
  await link.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/index/`));
});

test('the template of a data stream opens the templates filtered to its name', async ({ page }) => {
  await login(page);
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await goToTab(page, 'Data Streams');
  const link = page.getByTestId('ds-template-link').first();
  if ((await link.count()) === 0) test.skip(true, 'the mock streams name no template');
  const name = await link.innerText();
  await link.click();
  await expect(page).toHaveURL(new RegExp(`#/c/${CLUSTER}/templates`));
  await expect(page.getByTestId('tpl-search')).toHaveValue(name);
});
