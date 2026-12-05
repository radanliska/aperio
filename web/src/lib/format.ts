/** Pure display helpers. */

export const EM_DASH = '\u2014';

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'] as const;

/** Human readable byte size with binary steps (ES reports `gb` as 1024^3 too). */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes)) return EM_DASH;
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${UNITS[unit]}`;
}

const intFormat = new Intl.NumberFormat('en-US');

export function formatInt(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return EM_DASH;
  return intFormat.format(n);
}

const pad = (n: number) => String(n).padStart(2, '0');

/** `YYYY-MM-DD HH:mm` in the browser's time zone. */
export function formatDateTime(epochMs: number | null | undefined): string {
  if (epochMs === null || epochMs === undefined || !Number.isFinite(epochMs)) return EM_DASH;
  const d = new Date(epochMs);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatPercent(p: number | null | undefined): string {
  if (p === null || p === undefined || !Number.isFinite(p)) return EM_DASH;
  return `${Math.round(p)}%`;
}

export function formatLoad(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return EM_DASH;
  return n.toFixed(2);
}

export type PercentLevel = 'ok' | 'warn' | 'crit';

/** Warning colors at >= 75 and >= 90. */
export function percentLevel(p: number): PercentLevel {
  return p >= 90 ? 'crit' : p >= 75 ? 'warn' : 'ok';
}

export const NODE_ROLE_NAMES: Record<string, string> = {
  m: 'master-eligible',
  d: 'data',
  i: 'ingest',
  r: 'remote cluster client',
  h: 'data hot',
  s: 'data content',
  w: 'data warm',
  c: 'data cold',
  f: 'data frozen',
  l: 'machine learning',
  t: 'transform',
  v: 'voting only',
  '-': 'coordinating only',
};

export function roleLabel(letter: string): string {
  return NODE_ROLE_NAMES[letter] ?? letter;
}

/** Seconds as `m:ss` (`125` -> `2:05`); negative and non-finite values count as 0. */
export function formatMmSs(seconds: number): string {
  const s = Number.isFinite(seconds) && seconds > 0 ? Math.floor(seconds) : 0;
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

/** A node uptime in the two largest units: `3d 4h`, `5h 12m`, `12m`, `40s`; a dash for no value. */
export function formatUptime(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return EM_DASH;
  const s = Math.floor(ms / 1000);
  const d = Math.floor(s / 86_400);
  const h = Math.floor((s % 86_400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m`;
  return `${s}s`;
}
