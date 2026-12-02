/**
 * The Aperio mark as a progress ring: the mark is drawn dim and the full-color layer is revealed by
 * a clockwise conic sweep that starts at 12 o'clock. The sweep angle comes only from a real
 * percentage; an indeterminate phase has no angle (the mark pulses instead).
 */

/** Degrees of the sweep for a percentage: 0 at 0 %, 360 at 100 %, clamped, rounded to 0.1 degree. */
export function percentToAngle(percent: number | null | undefined): number {
  if (percent === null || percent === undefined || !Number.isFinite(percent)) return 0;
  const p = Math.min(100, Math.max(0, percent));
  return Math.round(p * 3.6 * 10) / 10;
}
