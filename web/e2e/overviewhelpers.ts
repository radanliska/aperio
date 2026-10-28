import { expect, type Locator, type Page } from '@playwright/test';
import { CLUSTER } from './helpers';

export interface MatrixState {
  size: number;
  offset: number;
  /** Offset of the page that is on screen (`offset` is the one asked for). */
  modelOffset: number | null;
  loading: boolean;
  matched: number | null;
  rows: number;
  renderedRows: number;
  squares: number;
  colW: number;
}

export interface OverviewDebug {
  stats: { loads: number; lastMs: number; samples: number[] };
  state: () => MatrixState;
}

export const matrixState = (page: Page): Promise<MatrixState> =>
  page.evaluate(() => (window as unknown as { __apOverview: OverviewDebug }).__apOverview.state());

export const matrixScroller = (page: Page): Locator => page.getByTestId('matrix-scroller');
export const cards = (page: Page): Locator => page.getByTestId('index-card');

/** The full index names of the header cards, left to right (the card text is shortened). */
export const cardNames = (page: Page): Promise<string[]> =>
  page.locator('[data-testid="index-card"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-index') ?? ''));

/** Opens the Overview tab on its default "Shards" view and waits for the first page. */
export async function openMatrix(page: Page): Promise<MatrixState> {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  return waitMatrix(page);
}

/** Waits until a page is on screen and no request is in flight. */
export async function waitMatrix(page: Page): Promise<MatrixState> {
  await expect(cards(page).first()).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('.matrix .busy')).toHaveCount(0, { timeout: 30_000 });
  return matrixState(page);
}

/** Scrolls the matrix vertically (CSS pixels from the top) and waits one frame. */
export async function scrollMatrix(page: Page, top: number): Promise<void> {
  await matrixScroller(page).evaluate(async (el, y) => {
    el.scrollTop = y;
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r(null))));
  }, top);
}

/** Scrolls down until at least one shard square is rendered (the first node rows of the mock hold few shards). */
export async function scrollToSquares(page: Page): Promise<void> {
  for (let top = 0; top < 9000; top += 600) {
    await scrollMatrix(page, top);
    if ((await page.locator('[data-sq]').count()) > 0) return;
  }
  throw new Error('no shard square found on this page');
}

/** "Showing indices 1-10 of 50,000" -> numbers. */
export async function summaryNumbers(page: Page): Promise<{ first: number; last: number; matched: number }> {
  const text = (await page.getByTestId('matrix-summary').innerText()).replace(/,/g, '');
  const m = /Showing indices (\d+)-(\d+) of (\d+)/.exec(text);
  if (!m) throw new Error(`cannot parse the summary: "${text}"`);
  return { first: Number(m[1]), last: Number(m[2]), matched: Number(m[3]) };
}
