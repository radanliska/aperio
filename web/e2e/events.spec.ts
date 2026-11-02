import { execSync } from 'node:child_process';
import { expect, test, type Page } from '@playwright/test';
import { CLUSTER, PASS, USER, login } from './helpers';

/**
 * Stage 5: live events over SSE. These tests change the mock ES at runtime through its own
 * HTTP API and need to know where it is:
 *
 *   APERIO_E2E_MOCK          base URL of the mock ES (for example http://127.0.0.1:9330); tests that mutate skip without it
 *   APERIO_E2E_MOCK_AUTH     "user:password" for the mock (default elastic:changeme)
 *   APERIO_E2E_BACKEND       ap-server itself (for example http://127.0.0.1:9331), for the server-side stream-count checks
 *   APERIO_E2E_RESTART_CMD   shell command that restarts ap-server with the SAME session key (restart test)
 *   APERIO_E2E_INDEX_PREFIX  only mutate indices with this name prefix (real clusters; the tests delete and close indices)
 *
 * The app under test (APERIO_E2E_URL) is served with the server refresh interval at about 1 s.
 */
const MOCK = process.env['APERIO_E2E_MOCK'];
const MOCK_AUTH = process.env['APERIO_E2E_MOCK_AUTH'] ?? 'elastic:changeme';
const BACKEND = process.env['APERIO_E2E_BACKEND'];
const RESTART = process.env['APERIO_E2E_RESTART_CMD'];
/** Only indices whose name starts with this are mutated (use it against a real cluster that holds other data). */
const PREFIX = process.env['APERIO_E2E_INDEX_PREFIX'] ?? '';

async function mock(method: string, path: string, body?: unknown): Promise<Response> {
  const init: RequestInit = {
    method,
    headers: {
      authorization: `Basic ${Buffer.from(MOCK_AUTH).toString('base64')}`,
      'content-type': 'application/json',
    },
  };
  if (body !== undefined) init.body = JSON.stringify(body);
  return fetch(`${MOCK}${path}`, init);
}

const used = new Set<string>();
/** An open, non-system index nobody used in this run. */
async function pickIndex(): Promise<string> {
  const res = await mock('GET', '/_cat/indices?format=json&h=index,status');
  const rows = (await res.json()) as Array<{ index: string; status: string }>;
  const row = rows.find((r) => r.status === 'open' && !r.index.startsWith('.') && r.index.startsWith(PREFIX) && !used.has(r.index));
  if (!row) throw new Error('no free index left in the mock');
  used.add(row.index);
  return row.index;
}

const stateOf = (page: Page) => page.getByTestId('stream-state');
const eventRow = (page: Page, text: string | RegExp) => page.getByRole('listitem').filter({ hasText: text });

async function openEvents(page: Page, refreshMs = 5000): Promise<void> {
  await page.addInitScript((ms) => localStorage.setItem('ap.refreshMs', String(ms)), refreshMs);
  await login(page);
  await page.goto(`#/c/${CLUSTER}/events`);
  await expect(stateOf(page)).toHaveAttribute('data-state', 'live');
}

test.describe('live events against the mock', () => {
  test.skip(!MOCK, 'set APERIO_E2E_MOCK to the mock ES base URL');

  test('a change shows up within seconds and nothing polls while the stream is live', async ({ page }) => {
    const summaryRequests: number[] = [];
    page.on('request', (r) => {
      if (r.url().includes('/summary')) summaryRequests.push(Date.now());
    });
    await openEvents(page, 5000);
    await page.screenshot({ path: 'e2e/screenshots/events-empty.png' });

    // With a 5 s interval a poll would show up in 6.5 s; live, only the 60 s safety net remains.
    const before = summaryRequests.length;
    await page.waitForTimeout(6500);
    expect(summaryRequests.length - before, 'summary requests while idle and live').toBe(0);

    const name = await pickIndex();
    const t0 = Date.now();
    expect((await mock('DELETE', `/${name}`)).ok).toBe(true);
    await expect(eventRow(page, `Index ${name} was deleted`)).toBeVisible({ timeout: 8000 });
    const latency = Date.now() - t0;
    console.log(`mutation -> visible event: ${latency} ms (server refresh 1 s, client interval 5 s)`);
    expect(latency).toBeLessThan(4500);
    await expect(eventRow(page, `Index ${name} was deleted`).getByText('Deleted', { exact: true })).toBeVisible();
  });

  test('the indices list updates by invalidation, the Events tab shows a badge and clears it', async ({ page }) => {
    await openEvents(page, 5000);
    const name = await pickIndex();
    await page.goto(`#/c/${CLUSTER}/indices`);
    await page.getByPlaceholder(/Filter by name/).fill(name);
    const row = page.getByRole('row').filter({ hasText: name });
    await expect(row).toBeVisible();
    await expect(page.getByTestId('events-badge')).toHaveCount(0);

    const t0 = Date.now();
    await mock('DELETE', `/${name}`);
    await expect(row).toHaveCount(0, { timeout: 8000 }); // no click, no timer: the event refetched the window
    console.log(`mutation -> indices list updated: ${Date.now() - t0} ms`);

    const badge = page.getByTestId('events-badge');
    if (PREFIX) {
      // A live cluster may report more than the deletion in the same moment (health, shard counts of
      // its own rebalancing): the badge counts at least that one event.
      await expect(badge).toHaveText(/^[1-9]\d*$/);
    } else {
      await expect(badge).toHaveText('1');
    }
    await page.screenshot({ path: 'e2e/screenshots/events-badge.png', clip: { x: 0, y: 0, width: 1440, height: 140 } });
    await page.getByRole('link', { name: /^Events/ }).click();
    await expect(eventRow(page, `Index ${name} was deleted`)).toBeVisible();
    await expect(badge).toHaveCount(0);
    // While the Events tab is shown nothing counts as unseen.
    const other = await pickIndex();
    await mock('DELETE', `/${other}`);
    await expect(eventRow(page, `Index ${other} was deleted`)).toBeVisible({ timeout: 8000 });
    await expect(badge).toHaveCount(0);
  });

  test('pause holds events back, resume releases them, clear empties the list', async ({ page }) => {
    await openEvents(page);
    await page.getByRole('button', { name: 'Pause' }).click();
    const a = await pickIndex();
    const b = await pickIndex();
    await mock('DELETE', `/${a}`);
    await mock('POST', `/${b}/_close`);
    // Two index events plus whatever cluster-level events (shard totals, health) the change causes.
    await expect(page.getByTestId('events-pending')).toHaveText(/^\d+ new$/, { timeout: 8000 });
    await expect(eventRow(page, a)).toHaveCount(0);
    await expect(page.getByText(/Paused\. New events are held back/)).toBeVisible();
    await page.locator('button.pause').click();
    await expect(eventRow(page, `Index ${a} was deleted`)).toBeVisible();
    await expect(eventRow(page, `Index ${b} was closed`)).toBeVisible();
    // The link of a closed index opens the Indices tab filtered by its name.
    await eventRow(page, `Index ${b} was closed`).getByRole('link', { name: b }).click();
    await expect(page).toHaveURL(/#\/c\/[^/]+\/indices/);
    await expect(page.getByPlaceholder(/Filter by name/)).toHaveValue(b);
    await mock('POST', `/${b}/_open`);
    await page.goto(`#/c/${CLUSTER}/events`);
    await expect(eventRow(page, `Index ${b} was opened`)).toBeVisible({ timeout: 8000 });
    await page.getByRole('button', { name: 'Clear' }).click();
    await expect(page.getByTestId('events-count')).toContainText('0 events');
  });

  test('the kind filter and the text filter work and the kind filter is remembered', async ({ page }) => {
    await openEvents(page);
    const a = await pickIndex();
    await mock('DELETE', `/${a}`);
    await expect(eventRow(page, `Index ${a} was deleted`)).toBeVisible({ timeout: 8000 });
    await page.getByRole('group', { name: 'Event kinds' }).getByRole('button', { name: 'Indices' }).click();
    // On a cluster with replicas the delete also raises shard events that name the index (another
    // kind); the index event itself is gone.
    const deleted = eventRow(page, `Index ${a} was deleted`);
    await expect(deleted).toHaveCount(0);
    await page.reload();
    await expect(page.getByRole('group', { name: 'Event kinds' }).getByRole('button', { name: 'Indices' })).toHaveAttribute(
      'aria-pressed',
      'false',
    );
    await page.getByRole('button', { name: 'Reset filters' }).click();
    await expect(deleted).toBeVisible();
    await page.getByPlaceholder(/Filter events/).fill('no-such-thing');
    await expect(eventRow(page, a)).toHaveCount(0);
    await page.getByPlaceholder(/Filter events/).fill(a.slice(0, 12));
    await expect(deleted).toBeVisible();
  });

  test('a hidden tab shows the count in its title and closes the stream after two minutes; showing it reopens', async ({ page }) => {
    await page.clock.install({ time: Date.now() });
    await openEvents(page);
    const title = await page.title();
    const hide = (hidden: boolean) =>
      page.evaluate((h) => {
        Object.defineProperty(document, 'hidden', { value: h, configurable: true });
        document.dispatchEvent(new Event('visibilitychange'));
      }, hidden);
    await hide(true);
    const name = await pickIndex();
    await mock('DELETE', `/${name}`);
    await expect.poll(() => page.title(), { timeout: 8000 }).toMatch(/^\(\d+\) /);
    await page.clock.fastForward(150_000);
    await expect(stateOf(page)).toHaveAttribute('data-state', 'off');
    await expect(stateOf(page)).toHaveAttribute('title', /background/);
    await hide(false);
    await expect(stateOf(page)).toHaveAttribute('data-state', 'live');
    expect(await page.title()).toBe(title);
  });

  test('restarting ap-server shows reconnecting, then live with a full invalidation', async ({ page }) => {
    test.skip(!RESTART, 'set APERIO_E2E_RESTART_CMD');
    const refetches: string[] = [];
    page.on('request', (r) => {
      const u = new URL(r.url());
      if (/\/(summary|indices)$/.test(u.pathname)) refetches.push(u.pathname);
    });
    await openEvents(page);
    await page.evaluate(() => {
      const w = window as unknown as { __states: string[] };
      w.__states = [];
      new MutationObserver((records) => {
        for (const r of records) w.__states.push((r.target as HTMLElement).getAttribute('data-state') ?? '');
      }).observe(document.body, { subtree: true, attributes: true, attributeFilter: ['data-state'] });
    });
    const before = refetches.length;
    const seen = () => page.evaluate(() => (window as unknown as { __states: string[] }).__states);
    execSync(RESTART!, { stdio: 'ignore' });
    await expect.poll(seen, { timeout: 15_000 }).toContain('reconnecting');
    await expect.poll(async () => (await seen()).includes('live'), { timeout: 40_000 }).toBe(true);
    await expect(stateOf(page)).toHaveAttribute('data-state', 'live');
    const states = await seen();
    console.log(`connection states after restart: ${states.join(' -> ')}`);
    expect(states).toContain('reconnecting');
    expect(states[states.length - 1]).toBe('live');
    await expect.poll(() => refetches.length - before, { timeout: 8000 }).toBeGreaterThan(0);
    await expect(page.getByRole('listitem').filter({ hasText: /server restarted/ })).toBeVisible();
    await page.screenshot({ path: 'e2e/screenshots/events-after-restart.png' });
    // and it still works
    const name = await pickIndex();
    await mock('DELETE', `/${name}`);
    await expect(eventRow(page, `Index ${name} was deleted`)).toBeVisible({ timeout: 8000 });
  });
});

async function drain(res: Response): Promise<void> {
  const reader = res.body?.getReader();
  try {
    while (reader && !(await reader.read()).done) {
      // discard
    }
  } catch {
    // aborted
  }
}

/** Streams opened straight against ap-server with an own session of the same user. */
async function openStreams(n: number): Promise<{ statuses: number[]; close: () => void; cookie: string }> {
  const login = await fetch(`${BACKEND}/api/auth/login`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-requested-with': 'aperio' },
    body: JSON.stringify({ username: USER, password: PASS }),
  });
  const cookie = (login.headers.getSetCookie?.() ?? []).map((c) => c.split(';')[0]).join('; ');
  const controllers: AbortController[] = [];
  const statuses: number[] = [];
  for (let i = 0; i < n; i++) {
    const c = new AbortController();
    controllers.push(c);
    const res = await fetch(`${BACKEND}/api/c/${CLUSTER}/events`, { headers: { cookie }, signal: c.signal });
    statuses.push(res.status);
    if (!res.ok) c.abort();
    // Drain in the background: an unreferenced, unread body can be garbage collected, which closes it.
    else void drain(res);
  }
  return { statuses, cookie, close: () => controllers.forEach((c) => c.abort()) };
}

test.describe('stream limits (needs APERIO_E2E_BACKEND)', () => {
  test.skip(!BACKEND, 'set APERIO_E2E_BACKEND to the ap-server base URL');

  test('429 with 16 streams open: shows reconnecting, recovers when streams are released', async ({ page }) => {
    const held = await openStreams(16);
    try {
      expect(held.statuses.every((s) => s === 200)).toBe(true);
      await page.addInitScript(() => localStorage.setItem('ap.refreshMs', '5000'));
      await login(page);
      await page.goto(`#/c/${CLUSTER}/events`);
      await expect(stateOf(page)).toHaveAttribute('data-state', 'reconnecting', { timeout: 10_000 });
      await expect(stateOf(page)).toHaveAttribute('title', /Too many/);
      // The list views still work: polling is the fallback.
      await page.goto(`#/c/${CLUSTER}/indices`);
      await expect(page.locator('.count')).toContainText(/indices/);
      held.close();
      await expect(stateOf(page)).toHaveAttribute('data-state', 'live', { timeout: 60_000 });
    } finally {
      held.close();
    }
  });

  test('logout closes the stream on the server', async ({ page }) => {
    await openEvents(page);
    const others = await openStreams(15);
    try {
      expect(others.statuses.every((s) => s === 200)).toBe(true);
      // 15 + the page = 16: one more is refused, so the page's stream counts.
      const full = await openStreams(1);
      expect(full.statuses).toEqual([429]);
      await page.getByRole('button', { name: 'Sign out' }).click();
      await expect(page).toHaveURL(/#\/login/);
      await expect
        .poll(
          async () => {
            const probe = await openStreams(1);
            probe.close();
            return probe.statuses[0];
          },
          { timeout: 10_000, intervals: [300, 500, 1000] },
        )
        .toBe(200);
    } finally {
      others.close();
    }
  });
});

test.describe('all event kinds (stubbed EventSource, real server for the rest)', () => {
  const synthetic = (storm: boolean) => {
    const w = window as unknown as { EventSource: unknown };
    const base = Date.now();
    class Fake {
      readyState = 0;
      private l: Record<string, Array<(e: Event) => void>> = {};
      constructor() {
        setTimeout(() => {
          this.readyState = 1;
          this.d('open');
          this.d('hello', { version: 20, epoch: 7, refresh_interval_ms: 1000 });
          const c = (from: number, to: number) => ({ from, to });
          const msg = (version: number, minutesAgo: number, events: unknown[], omitted: unknown[] = []) =>
            this.d('change', { version, taken_at: base - minutesAgo * 60_000, events, omitted });
          msg(15, 9, [
            { kind: 'index_added', name: 'logs-app-orders-2026.10.29', health: 'green', status: 'open', pri: 3, rep: 1 },
            { kind: 'index_shards_changed', name: 'logs-app-orders-2026.10.28', pri_from: 1, pri_to: 3, rep_from: 1, rep_to: 1 },
          ]);
          msg(
            17,
            6,
            [
              { kind: 'cluster_health_changed', from: 'green', to: 'yellow' },
              { kind: 'node_left', name: 'es-hot-003' },
              { kind: 'master_changed', from: 'es-master-1', to: 'es-master-2' },
              { kind: 'index_health_changed', name: 'metrics-system-billing-2026.10.28', from: 'green', to: 'yellow' },
              { kind: 'index_health_changed', name: 'metrics-system-billing-2026.10.27', from: 'yellow', to: 'red' },
              { kind: 'shard_counts_changed', unassigned: c(0, 12), initializing: c(0, 0), relocating: c(0, 3) },
              { kind: 'shard_relocating', index: 'logs-k8s-api-2026.10.29', shard: 1, primary: false, from_node: 'es-hot-001', to_node: 'es-hot-002' },
            ],
            [{ kind: 'index_added', count: 250 }],
          );
          msg(19, 2, [
            { kind: 'cluster_health_changed', from: 'yellow', to: 'green' },
            { kind: 'node_joined', name: 'es-hot-003', ip: '10.0.3.17' },
            { kind: 'index_deleted', name: 'logs-app-old-2025.01.01' },
            { kind: 'index_status_changed', name: 'logs-nginx-edge-2026.10.20', from: 'open', to: 'close' },
            { kind: 'index_status_changed', name: 'logs-nginx-edge-2026.10.19', from: 'close', to: 'open' },
            { kind: 'index_health_changed', name: 'metrics-system-billing-2026.10.27', from: 'red', to: 'green' },
            { kind: 'shard_moved', index: 'logs-k8s-api-2026.10.29', shard: 1, primary: false, from_node: 'es-hot-001', to_node: 'es-hot-002' },
          ]);
          this.d('reset', { version: 20, reason: 'the consumer fell behind' });
          // a storm, to exercise the cap and the virtualization
          if (storm) {
            const big = Array.from({ length: 450 }, (_, i) => ({ kind: 'index_deleted', name: `storm-${i}` }));
            for (let v = 21; v < 27; v++) msg(v, 0, big);
          }
        }, 80);
      }
      addEventListener(t: string, f: (e: Event) => void) {
        (this.l[t] ??= []).push(f);
      }
      close() {
        this.readyState = 2;
      }
      private d(type: string, data?: unknown) {
        const e = new MessageEvent(type, data === undefined ? {} : { data: JSON.stringify(data) });
        (this.l[type] ?? []).forEach((f) => f(e));
      }
    }
    w.EventSource = Fake;
  };

  for (const scheme of ['light', 'dark'] as const) {
    test(`renders every kind (${scheme})`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: scheme });
      await page.addInitScript(synthetic, false);
      await login(page);
      await page.goto(`#/c/${CLUSTER}/events`);
      await expect(stateOf(page)).toHaveAttribute('data-state', 'live');
      await expect(eventRow(page, 'Cluster health changed from green to yellow')).toBeVisible();
      await expect(eventRow(page, 'Node es-hot-003 left the cluster')).toBeVisible();
      await expect(eventRow(page, 'Node es-hot-003 joined the cluster (10.0.3.17)')).toBeVisible();
      await expect(eventRow(page, 'Master changed from es-master-1 to es-master-2')).toBeVisible();
      await expect(eventRow(page, 'Replica shard 1 of logs-k8s-api-2026.10.29 is relocating from es-hot-001 to es-hot-002')).toBeVisible();
      await expect(eventRow(page, 'Replica shard 1 of logs-k8s-api-2026.10.29 moved from es-hot-001 to es-hot-002')).toBeVisible();
      await expect(eventRow(page, 'and 250 more index added events (not listed)')).toBeVisible();
      await expect(eventRow(page, /event history was reset/i)).toBeVisible();
      // The connect-time backlog is not "unseen" and the replayed list is newest first.
      await expect(page.getByTestId('events-badge')).toHaveCount(0);
      const first = await page.getByRole('listitem').first().innerText();
      expect(first).toMatch(/reset/i);
      // The summary strip above the list has loaded, so the screenshot shows the whole screen.
      await expect(page.getByText('Loading summary')).toHaveCount(0);
      await page.screenshot({ path: `e2e/screenshots/events-kinds-${scheme}.png` });
    });
  }

  test('a storm is capped at 2000 entries and stays virtualized', async ({ page }) => {
    await page.addInitScript(synthetic, true);
    await login(page);
    await page.goto(`#/c/${CLUSTER}/events`);
    await expect(page.getByTestId('events-count')).toContainText('2,000 events (newest 2,000 kept)');
    expect(await page.getByRole('listitem').count()).toBeLessThan(80);
    await page.screenshot({ path: 'e2e/screenshots/events-storm.png' });
    // Memory: the capped log of 2000 entries must stay far below the 100 MB budget.
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Performance.enable');
    await cdp.send('HeapProfiler.collectGarbage');
    const { metrics } = await cdp.send('Performance.getMetrics');
    const heap = metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? -1;
    console.log(`JS heap with 2000 events in the log: ${(heap / 1024 / 1024).toFixed(1)} MB`);
    expect(heap).toBeLessThan(100 * 1024 * 1024);
    await page.getByPlaceholder(/Filter events/).fill('storm-1');
    await expect(page.getByTestId('events-count')).toContainText(' of 2,000 events');
  });
});
