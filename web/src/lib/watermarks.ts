/**
 * Disk watermark figures of the Nodes tab. The server turns the cluster's watermarks into
 * `disk_marks` per node (the used bytes at which the node reaches low, high, and flood stage);
 * everything here is arithmetic on those and the node's use.
 */
import type { DiskMarks } from '../api-types/DiskMarks';
import type { Watermarks } from '../api-types/Watermarks';
import { EM_DASH, formatBytes } from './format';

export type MarkName = 'low' | 'high' | 'flood';
export type MarkLevel = 'ok' | 'warn' | 'crit';

const ORDER: readonly MarkName[] = ['low', 'high', 'flood'];
const LABEL: Record<MarkName, string> = { low: 'low', high: 'high', flood: 'flood stage' };

export interface NextMark {
  /** The next mark that is not reached yet; `flood` once every mark is passed. */
  name: MarkName;
  /** Bytes of room left to it; zero or negative once the node is at or past flood stage. */
  bytes: number;
  /** How many marks the use has reached (0 to 3). */
  passed: number;
}

const present = (n: number | null | undefined): n is number => n !== null && n !== undefined && Number.isFinite(n);

/** The next mark and the room left, the same rule as the server's sort key. Null without figures. */
export function nextMark(used: number | null | undefined, marks: DiskMarks | null | undefined): NextMark | null {
  if (!present(used) || !marks) return null;
  let passed = 0;
  for (const name of ORDER) {
    if (used < marks[name]) return { name, bytes: marks[name] - used, passed };
    passed++;
  }
  return { name: 'flood', bytes: marks.flood - used, passed };
}

/** Warning level: nothing reached is ok, low reached is a warning, high or flood stage is critical. */
export function markLevel(next: NextMark | null): MarkLevel {
  if (!next) return 'ok';
  return next.passed === 0 ? 'ok' : next.passed === 1 ? 'warn' : 'crit';
}

/** `12 GB to low`, `over low, 3 GB to high`, `over high, 1 GB to flood stage`, `over flood stage`; a dash without figures. */
export function toMarkText(next: NextMark | null): string {
  if (!next) return EM_DASH;
  if (next.passed >= 3) return 'over flood stage';
  const room = `${formatBytes(next.bytes)} to ${LABEL[next.name]}`;
  if (next.passed === 0) return room;
  return `over ${LABEL[ORDER[next.passed - 1] ?? 'low']}, ${room}`;
}

/** Positions of the three marks on the bar in percent of the disk; null without a size. */
export function markPositions(
  total: number | null | undefined,
  marks: DiskMarks | null | undefined,
): { name: MarkName; pct: number }[] {
  if (!present(total) || total <= 0 || !marks) return [];
  return ORDER.map((name) => ({ name, pct: Math.min(100, Math.max(0, (marks[name] / total) * 100)) }));
}

/** The title of a mark tick: `low watermark: 85% used (reached at 850 GB)`. */
export function markTitle(name: MarkName, wm: Watermarks | null | undefined, atBytes: number): string {
  const mark = wm ? (name === 'flood' ? wm.flood : wm[name]) : null;
  const rule = mark
    ? mark.kind === 'bytes'
      ? `${formatBytes(mark.bytes)} free`
      : `${mark.raw} used${mark.max_headroom_bytes !== null ? `, or ${formatBytes(mark.max_headroom_bytes)} free on big disks` : ''}`
    : null;
  return `${LABEL[name]} watermark${rule ? `: ${rule}` : ''} (reached at ${formatBytes(atBytes)} used)`;
}

/** A sentence for the legend about where the values come from. */
export function watermarkSource(wm: Watermarks | null | undefined): string | null {
  if (!wm) return null;
  if (!wm.enabled) {
    return 'The disk watermarks are switched off in this cluster (cluster.routing.allocation.disk.threshold_enabled is false).';
  }
  const values = `low ${wm.low.raw}, high ${wm.high.raw}, flood stage ${wm.flood.raw}`;
  return wm.source === 'cluster'
    ? `Disk watermarks read from the cluster settings: ${values}.`
    : `Default disk watermarks assumed (${values}): ${wm.note ?? 'the cluster settings were not read'}.`;
}
