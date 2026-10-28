import { expect, type Locator, type Page } from '@playwright/test';
import { CLUSTER } from './helpers';

export interface GridState {
  mode: 'slice' | 'aggregate';
  K: number;
  M: number;
  t: number;
  rows: number;
  cols: number;
  matched: number | null;
  heldTiles: number;
  heldCells: number;
  heldChunks: number;
  complete: boolean;
}

export interface GridDebug {
  stats: { draws: number; lastMs: number; maxMs: number; samples: number[] };
  state: () => GridState;
}

export const gridState = (page: Page): Promise<GridState> =>
  page.evaluate(() => (window as unknown as { __apGrid: GridDebug }).__apGrid.state());

export const scrollerOf = (page: Page): Locator => page.getByTestId('grid-scroller');

/**
 * Opens the Overview tab, switches to its "Density map" view (the Cerebro-style "Shards" view is
 * the default) and waits until the visible chunks are loaded and drawn.
 */
export async function openGrid(page: Page): Promise<void> {
  await page.goto(`./#/c/${CLUSTER}/grid`);
  await page.getByTestId('view-density').click();
  await waitGridComplete(page);
}

/**
 * Makes the Overview tab open on the density map without a click (for specs that time the first
 * paint). Writes the preference into the page that is already open (a hash navigation does not
 * reload it) and into every page that opens later.
 */
export async function preferDensityMap(page: Page): Promise<void> {
  const set = () => {
    try {
      localStorage.setItem('ap.overviewView', '"density"');
    } catch {
      /* storage blocked: the default view stays */
    }
  };
  await page.addInitScript(set);
  await page.evaluate(set);
}

export async function waitGridComplete(page: Page): Promise<GridState> {
  await expect
    .poll(
      async () => {
        const ok = await page.evaluate(() => {
          const g = (window as unknown as { __apGrid?: GridDebug }).__apGrid;
          if (!g) return false;
          const s = g.state();
          return s.matched !== null && s.complete;
        });
        return ok;
      },
      { timeout: 30_000 },
    )
    .toBe(true);
  // let the frame that draws the data finish
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r(null)))));
  return gridState(page);
}

/** Center of the cell area of the scroller in page coordinates, with an offset inside it. */
export async function cellAreaPoint(page: Page, fx: number, fy: number): Promise<{ x: number; y: number }> {
  const box = await scrollerOf(page).boundingBox();
  if (!box) throw new Error('no scroller');
  const LW = 240;
  const HH = 104;
  return { x: box.x + LW + (box.width - LW - 16) * fx, y: box.y + HH + (box.height - HH - 16) * fy };
}

/** Zooms with ctrl+wheel at a point of the cell area. Negative deltaY zooms in. */
export async function zoomAt(page: Page, fx: number, fy: number, deltaY: number, steps = 1): Promise<void> {
  const p = await cellAreaPoint(page, fx, fy);
  await page.mouse.move(p.x, p.y);
  await page.keyboard.down('Control');
  for (let i = 0; i < steps; i++) await page.mouse.wheel(0, deltaY);
  await page.keyboard.up('Control');
}
