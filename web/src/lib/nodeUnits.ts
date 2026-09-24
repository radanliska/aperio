/**
 * Absolute figures of the Nodes tab ("3.2 / 8 GB", "1.2 of 4 cores"). Every function returns
 * null when an input is missing, so the cell can show an em dash instead of a made-up number.
 */

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'] as const;

const present = (n: number | null | undefined): n is number => n !== null && n !== undefined && Number.isFinite(n);

/** A number with up to two decimals (none from 100 on, one from 10 on); no trailing zeros. */
export function trimmedNumber(v: number): string {
  const digits = v >= 100 ? 0 : v >= 10 ? 1 : 2;
  return String(Number(v.toFixed(digits)));
}

/**
 * `used / max` in one common unit, chosen by `max` (binary steps, like ES `gb`): `3.2 / 8 GB`.
 * Null when either value is missing or the capacity is not positive.
 */
export function formatUsedOfMax(used: number | null | undefined, max: number | null | undefined): string | null {
  if (!present(used) || !present(max) || max <= 0) return null;
  let unit = 0;
  while (max >= 1024 ** (unit + 1) && unit < UNITS.length - 1) unit++;
  const div = 1024 ** unit;
  return `${trimmedNumber(used / div)} / ${trimmedNumber(max / div)} ${UNITS[unit]}`;
}

/** Cores in use: the CPU percentage of the node times its processors. Null when either is missing. */
export function cpuCoresUsed(cpuPct: number | null | undefined, cores: number | null | undefined): number | null {
  if (!present(cpuPct) || !present(cores) || cores <= 0) return null;
  return (cpuPct * cores) / 100;
}

/** `1.2 of 4 cores` (`0.3 of 1 core`); null when the percentage or the core count is missing. */
export function formatCpuCores(cpuPct: number | null | undefined, cores: number | null | undefined): string | null {
  const used = cpuCoresUsed(cpuPct, cores);
  if (used === null || !present(cores)) return null;
  return `${trimmedNumber(used)} of ${trimmedNumber(cores)} ${cores === 1 ? 'core' : 'cores'}`;
}

/** Use as a percentage from the byte figures, for the bar when ES gave no percentage. */
export function pctOf(used: number | null | undefined, max: number | null | undefined): number | null {
  if (!present(used) || !present(max) || max <= 0) return null;
  return Math.min(100, (used / max) * 100);
}
