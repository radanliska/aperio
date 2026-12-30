/**
 * Column fitting for the virtual table. A measurement may only ask for more room when a value really is cut, and never
 * by an amount that comes from its own rounding, otherwise every pass over the rows adds a pixel or two to a column.
 */

/** A cut of this many pixels or fewer is sub-pixel rounding of the layout, not a clipped value. */
export const CUT_TOLERANCE = 2;
/** A fitted column never grows past this many pixels (a single odd value may not take the screen). */
export const MAX_FIT = 420;

/**
 * The width a cell asks for, or `null` when nothing is cut. `clientWidth` is the cell as drawn, `cut` how much of its
 * content (or of a clipped child) does not fit. The answer is the content width, so the same cell asks for the same
 * width again and again however often it is measured.
 */
export function fitRequest(clientWidth: number, cut: number): number | null {
  if (cut <= CUT_TOLERANCE) return null;
  return Math.min(MAX_FIT, Math.ceil(clientWidth + cut));
}

/** Merge a request into the current widths: only ever to a larger width, only when the gain is more than rounding. */
export function mergeGrow(current: number | undefined, request: number | null, base: number): number | null {
  if (request === null) return null;
  const have = Math.max(base, current ?? 0);
  return request > have + CUT_TOLERANCE - 1 ? request : null;
}
