// Drives the real Aperio UI against the synthetic mock cluster and writes numbered PNG frames plus
// frames.json (capture time of every frame) into the directory given as the first argument.
// Not meant to be run by hand: scripts/make-demo.sh starts the mock and the server, runs this, and
// assembles the GIF (scripts/demo/assemble.mjs).
//
// Environment: APERIO_DEMO_URL (ap-server base URL), APERIO_DEMO_CLUSTER (default "mock"),
// APERIO_DEMO_CHANNEL (browser channel, default "chrome"; "" uses Playwright's chromium).
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const { chromium } = createRequire(resolve(here, '../../web/package.json'))('@playwright/test');

const out = resolve(process.argv[2] ?? 'frames');
const base = process.env.APERIO_DEMO_URL ?? 'http://127.0.0.1:9710/';
const cluster = process.env.APERIO_DEMO_CLUSTER ?? 'mock';
const channel = process.env.APERIO_DEMO_CHANNEL ?? 'chrome';
mkdirSync(out, { recursive: true });

const browser = await chromium.launch({ ...(channel ? { channel } : {}) });
// 1280x720 layout, rendered at 0.75 so the screenshots are natively 960x540 and stay sharp.
const ctx = await browser.newContext({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: 0.75, colorScheme: 'light' });
const page = await ctx.newPage();
page.setDefaultTimeout(45_000);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const url = (path) => `${base}#/c/${cluster}/${path}`;

// A visible mouse pointer (screenshots do not include the real one).
await page.addInitScript(() => {
  const mk = () => {
    if (document.getElementById('demo-cursor')) return;
    const c = document.createElement('div');
    c.id = 'demo-cursor';
    c.style.cssText = 'position:fixed;left:0;top:0;width:22px;height:22px;z-index:2147483647;pointer-events:none;transform:translate(-100px,-100px)';
    c.innerHTML = '<svg width="22" height="22" viewBox="0 0 22 22"><path d="M2 1l16 10-7 1.5L8 19z" fill="#111" stroke="#fff" stroke-width="1.5" stroke-linejoin="round"/></svg>';
    document.documentElement.appendChild(c);
    addEventListener('mousemove', (e) => (c.style.transform = `translate(${e.clientX}px,${e.clientY}px)`), true);
  };
  addEventListener('DOMContentLoaded', mk);
});

// Sign in (not recorded).
await page.goto(base);
await page.getByLabel('Username').fill('elastic');
await page.getByLabel('Password').fill('changeme');
await page.getByRole('button', { name: 'Sign in' }).click();
await page.waitForURL((u) => !u.hash.includes('login'));
await page.evaluate(() => localStorage.setItem('ap.overviewView', '"density"'));

// Frame recorder: a screenshot loop with timestamps; a pause is just time spent in `hold`.
const frames = [];
let recording = false;
let done = false;
const t0 = Date.now();
const loop = (async () => {
  let n = 0;
  while (!done) {
    if (!recording) { await sleep(20); continue; }
    const t = Date.now() - t0;
    await page.screenshot({ path: `${out}/f${String(n).padStart(4, '0')}.png`, animations: 'disabled' });
    frames.push(t);
    n++;
  }
})();
const hold = (ms) => sleep(ms * 0.6);
// Loading waits are not recorded: the frames before and after are simply adjacent in the GIF.
async function quiet(fn) {
  recording = false;
  await sleep(150);
  try { return await fn(); } finally { recording = true; }
}
let mx = 640, my = 360;
async function move(x, y, ms = 700) {
  ms *= 0.7;
  const steps = Math.max(4, Math.round(ms / 40));
  const sx = mx, sy = my;
  for (let i = 1; i <= steps; i++) {
    const k = i / steps, e = k * k * (3 - 2 * k); // ease in-out
    await page.mouse.move(sx + (x - sx) * e, sy + (y - sy) * e);
    await sleep(ms / steps);
  }
  mx = x; my = y;
}
async function clickAt(loc, ms = 700) {
  const b = await loc.boundingBox();
  await move(b.x + b.width / 2, b.y + b.height / 2, ms);
  await loc.click();
}
const refreshBtn = page.getByRole('button', { name: 'Refresh', exact: true });
async function refreshUntil(ready) {
  for (let i = 0; i < 120; i++) {
    if (await ready()) return;
    if (await refreshBtn.isEnabled()) await refreshBtn.click();
    await sleep(500);
  }
}
async function openMenu(group, item) {
  await clickAt(page.getByTestId(`nav-group-${group}`), 600);
  await hold(600);
  await clickAt(page.getByTestId(`nav-item-${item}`), 500);
}

console.log('scene 1: the density map of 50,000 indices; poster = the painted map.', Date.now() - t0);
await page.goto(url('grid'));
await page.getByTestId('view-density').waitFor();
await page.waitForFunction(() => window.__apGrid?.state().complete === true, null, { timeout: 120_000 });
await sleep(1500);
await page.mouse.move(mx, my);
recording = true;
await hold(1500);
await move(760, 660, 800);
await hold(1200); // tooltip of a cell
await move(1000, 700, 800);
await hold(1200);

console.log('scene 2: the Shards view with a detail card.', Date.now() - t0);
await clickAt(page.getByTestId('view-shards'), 800);
await quiet(() => page.getByTestId('index-card').first().waitFor({ timeout: 60_000 }));
await hold(1200);
await move(880, 624, 900);
await hold(1800);

console.log('scene 3: Data > Indices, filter and sort.', Date.now() - t0);
await openMenu('data', 'indices');
await quiet(() => page.locator('.body [role="row"]:has(.cell:not(.skeleton) .mono)').first().waitFor({ timeout: 60_000 }));
await hold(1500);
const filter = page.getByPlaceholder(/Filter by name/);
await clickAt(filter, 800);
await filter.pressSequentially('logs-nginx*', { delay: 70 });
await quiet(() => page.locator('.count').filter({ hasText: /of/ }).waitFor());
await hold(1500);
const sortBtn = (name) => page.getByRole('columnheader', { name }).locator('.sortbtn');
await clickAt(sortBtn(/Docs/), 800);
await quiet(() => page.getByRole('columnheader', { name: /Docs/ }).and(page.locator('[aria-sort="descending"],[aria-sort="ascending"]')).waitFor());
await hold(1800);
await clickAt(sortBtn(/Store size/), 700);
await quiet(() => page.getByRole('columnheader', { name: /Store size/ }).and(page.locator('[aria-sort="descending"],[aria-sort="ascending"]')).waitFor());
await hold(1800);

console.log('scene 4: Performance > Rates.', Date.now() - t0);
await openMenu('monitor', 'ops');
await page.getByTestId('ops-view').waitFor();
await hold(1200);
await clickAt(page.getByTestId('sub-rates'), 700);
await page.getByTestId('rates-panel').waitFor();
await quiet(() => refreshUntil(async () => (await page.getByTestId('rates-wait-note').count()) === 0 && (await page.getByTestId('rates-node-row').count()) > 0));
await move(640, 400, 800);
await hold(2200);

console.log('scene 5: Health check with findings.', Date.now() - t0);
await openMenu('monitor', 'health');
await quiet(() => page.getByTestId('health-summary').waitFor({ timeout: 60_000 }));
await hold(1200);
await move(500, 300, 900);
await hold(2200);

console.log('scene 6: Search analysis.', Date.now() - t0);
await openMenu('monitor', 'searchanalysis');
await quiet(() => page.getByTestId('shape-row').first().waitFor({ timeout: 60_000 }));
await hold(1500);
await move(640, 420, 800);
await hold(1800);
// Back to the density map, so the loop closes on the poster frame.
await quiet(async () => {
  await page.goto(url('grid'));
  await page.getByTestId('view-density').click();
  await page.waitForFunction(() => window.__apGrid?.state().complete === true, null, { timeout: 120_000 });
  await sleep(1000);
});
await move(640, 360, 300);
await hold(600);
recording = false;
done = true;
await loop;
await browser.close();
writeFileSync(`${out}/frames.json`, JSON.stringify(frames));
console.log(`${frames.length} frames over ${(frames.at(-1) / 1000).toFixed(1)} s`);
