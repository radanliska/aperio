/** Display helpers for the detail views (durations, counts, errors). Pure. */
import { ApiError } from './api';
import type { ApiError as WireError } from '../api-types/ApiError';
import { EM_DASH } from './format';

/** `1h 02m`, `3d 4h`, `12.3 s`, `450 ms` for a duration in milliseconds. */
export function formatDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return EM_DASH;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const s = ms / 1000;
  if (s < 60) return `${s < 10 ? s.toFixed(2) : s.toFixed(1)} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(Math.floor(s % 60)).padStart(2, '0')}s`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ${String(m % 60).padStart(2, '0')}m`;
  const d = Math.floor(h / 24);
  return `${d}d ${h % 24}h`;
}

/** Compact count: `1.2M`, `45.3k`, `812`. */
export function formatCompact(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return EM_DASH;
  const abs = Math.abs(n);
  if (abs < 1000) return String(Math.round(n));
  const units: Array<[number, string]> = [
    [1e12, 'T'],
    [1e9, 'B'],
    [1e6, 'M'],
    [1e3, 'k'],
  ];
  for (const [size, suffix] of units) {
    if (abs >= size) {
      const v = n / size;
      return `${v >= 100 ? v.toFixed(0) : v >= 10 ? v.toFixed(1) : v.toFixed(2)}${suffix}`;
    }
  }
  return String(n);
}

/** Ratio as a percentage 0-100, or null when it cannot be computed. */
export function ratioPercent(used: number | null | undefined, total: number | null | undefined): number | null {
  if (used === null || used === undefined || total === null || total === undefined || total <= 0) return null;
  return Math.min(100, Math.max(0, (used / total) * 100));
}

/** Turns the error object of a failed section (`{kind, message, es?}`) into an `ApiError` the views can show. */
export function sectionError(e: WireError): ApiError {
  const status = e.es?.status ?? (e.kind === 'forbidden' ? 403 : e.kind === 'not_found' ? 404 : 0);
  const kind = status === 403 || e.kind === 'forbidden' ? 'forbidden' : status === 401 ? 'unauthorized' : 'http';
  const extra: ConstructorParameters<typeof ApiError>[4] = { serverKind: e.kind };
  if (e.es) extra.es = e.es;
  return new ApiError(kind, status, e.message, e.es?.type ?? undefined, extra);
}

/** The reason Elasticsearch gave, verbatim (null when the error did not come from ES). */
export function esReason(error: unknown): string | null {
  if (!(error instanceof ApiError)) return null;
  return error.es?.reason ?? null;
}
