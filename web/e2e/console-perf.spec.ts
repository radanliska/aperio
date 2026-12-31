import { expect, test, type CDPSession, type Page } from '@playwright/test';
import { CLUSTER, goToTab, login } from './helpers';

const HEAP_LIMIT_BYTES = 100 * 1024 * 1024;

async function heapUsed(client: CDPSession): Promise<number> {
  await client.send('HeapProfiler.collectGarbage');
  await client.send('HeapProfiler.collectGarbage');
  const { metrics } = await client.send('Performance.getMetrics');
  return metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
}

const mb = (b: number) => (b / 1024 / 1024).toFixed(1);

async function focusBody(page: Page): Promise<void> {
  await page.getByTestId('console-body').locator('.cm-content').click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
}

test('50k indices: the REST console and a long autocomplete session stay within 100 MB of JS heap', async ({
  page,
}) => {
  test.setTimeout(240_000);
  await login(page);
  const client = await page.context().newCDPSession(page);
  await client.send('Performance.enable');

  await page.goto(`./#/c/${CLUSTER}/indices`);
  await expect(page.getByRole('link', { name: 'Nodes', exact: true })).toBeVisible();
  await page.waitForTimeout(1500);
  const indicesHeap = await heapUsed(client);

  await goToTab(page, 'REST console');
  await expect(page.getByTestId('console')).toBeVisible();
  await expect(page.getByTestId('console-body')).toHaveAttribute('data-engine', 'codemirror');
  await page.waitForTimeout(1000);
  const consoleHeap = await heapUsed(client);

  const path = page.getByTestId('console-path');
  const rounds = 30;
  let mappingCalls = 0;
  page.on('request', (r) => {
    if (r.url().includes('/mapping-fields')) mappingCalls++;
  });
  const t0 = Date.now();
  for (let i = 0; i < rounds; i++) {
    // Endpoint list and name suggestions in the path box.
    await path.fill('');
    await path.pressSequentially(i % 2 ? '/_cat/ind' : '/_clu', { delay: 10 });
    await expect(page.getByTestId('console-path-option').first()).toBeVisible();
    await path.press('Escape');
    // Body keys and field names from the mapping of explorer-demo.
    await page.getByTestId('console-method').selectOption('GET');
    await path.fill('/explorer-demo/_search');
    await focusBody(page);
    await page.keyboard.type('{"query": {"bo', { delay: 5 });
    await expect(page.locator('.cm-tooltip-autocomplete .cm-completionLabel').first()).toBeVisible();
    await page.keyboard.press('Escape');
    await focusBody(page);
    await page.keyboard.type('{"query": {"match": {"', { delay: 5 });
    await expect(page.locator('.cm-tooltip-autocomplete .cm-completionLabel').first()).toBeVisible();
    await page.keyboard.press('Escape');
    if (i % 6 === 0) {
      await focusBody(page);
      await path.fill('/_cluster/health');
      await path.press('Enter');
      await expect(page.getByTestId('console-status')).toBeVisible();
    }
  }
  const workoutMs = Date.now() - t0;
  const afterWorkout = await heapUsed(client);
  const dom = await page.evaluate(() => document.querySelectorAll('*').length);

  console.log(
    [
      `[console-perf] JS heap: indices screen ${mb(indicesHeap)} MB, console opened ${mb(consoleHeap)} MB, after ${rounds} autocomplete rounds ${mb(afterWorkout)} MB`,
      `[console-perf] workout: ${rounds} rounds (path list, body keys, field names), ${mappingCalls} mapping-fields calls, ${workoutMs} ms, ${dom} DOM nodes`,
    ].join('\n'),
  );

  expect(consoleHeap).toBeLessThan(HEAP_LIMIT_BYTES);
  expect(afterWorkout).toBeLessThan(HEAP_LIMIT_BYTES);
});
