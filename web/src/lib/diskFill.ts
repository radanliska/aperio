/**
 * Time until a node's disk reaches its watermarks: turns the answer of `GET node-disk-fill` into
 * the text of the Nodes table and the lines of the tooltip. The server gives the point estimate of
 * each watermark per refresh; the successive estimates of a node and a watermark are kept in an
 * `EstimateTracker` (`estimate.ts`), which turns them into a RANGE ("5 h - 5 h 30 min") and says
 * "cannot estimate yet" until it has three. Pure, no DOM and no Svelte.
 */
import type { FillTarget } from '../api-types/FillTarget';
import type { NodeDiskFillResponse } from '../api-types/NodeDiskFillResponse';
import type { NodeDiskFillRow } from '../api-types/NodeDiskFillRow';
import { EstimateTracker, formatRange, NO_ESTIMATE_TEXT } from './estimate';
import { EM_DASH, formatBytes } from './format';

const MINUTE = 60_000;

/** The estimates of a node are kept this long (a refresh may be as slow as five minutes). */
const TRACKER_WINDOW_MS = 30 * MINUTE;

export type FillLevel = 'none' | 'ok' | 'warn' | 'crit';

export interface FillView {
  /** The cell text: the headline watermark and its range, or the state ("not growing"). */
  text: string;
  /** For the color of the cell. */
  level: FillLevel;
  /** One line per watermark, for the tooltip and the node detail. */
  lines: string[];
}

const NAMES: Record<string, string> = { low: 'low watermark', high: 'high watermark', flood: 'flood-stage watermark' };

export const targetLabel = (name: string): string => NAMES[name] ?? name;

/** Keeps the estimates of every node and watermark between refreshes. One per screen. */
export class DiskFillTrackers {
  private nodes = new Map<string, Map<string, EstimateTracker>>();

  /** Takes the point estimates of an answer. A node that left is forgotten. */
  update(resp: NodeDiskFillResponse): void {
    const present = new Set<string>();
    for (const row of resp.nodes) {
      present.add(row.node);
      for (const t of row.targets) {
        const tr = this.tracker(row.node, t.name);
        if (t.eta_s === null || !Number.isFinite(t.eta_s)) {
          // Crossed, not growing, or not known: older estimates no longer describe the node.
          tr.reset();
        } else {
          tr.push(resp.taken_at, t.eta_s * 1000);
        }
      }
    }
    for (const name of [...this.nodes.keys()]) if (!present.has(name)) this.nodes.delete(name);
  }

  private tracker(node: string, target: string): EstimateTracker {
    let perNode = this.nodes.get(node);
    if (!perNode) this.nodes.set(node, (perNode = new Map()));
    let tr = perNode.get(target);
    if (!tr) perNode.set(target, (tr = new EstimateTracker(TRACKER_WINDOW_MS)));
    return tr;
  }

  /** The range text of a node and watermark at `nowMs` ("cannot estimate yet" below three samples). */
  rangeText(node: string, target: string, nowMs: number): string {
    return formatRange(this.nodes.get(node)?.get(target)?.range(nowMs) ?? null);
  }

  /** The sample count the screen has seen is not tracked: see `NO_ESTIMATE_TEXT`. */
  clear(): void {
    this.nodes.clear();
  }
}

const find = (row: NodeDiskFillRow, name: string): FillTarget | undefined => row.targets.find((t) => t.name === name);

/** Growth as text: `1.2 GB/h`, `45 MB/h`. Hourly because that is the scale of a filling disk. */
export function formatGrowthPerHour(bytesPerS: number | null | undefined): string {
  if (bytesPerS === null || bytesPerS === undefined || !Number.isFinite(bytesPerS)) return EM_DASH;
  return `${formatBytes(Math.abs(bytesPerS) * 3600)}/h`;
}

/** The line of one watermark: where the node stands against it and the range until it is reached. */
function targetLine(row: NodeDiskFillRow, t: FillTarget, trackers: DiskFillTrackers, nowMs: number): string {
  const label = targetLabel(t.name);
  if (t.crossed) return `Above the ${label}, by ${formatBytes(-t.margin_bytes)}.`;
  const room = `${formatBytes(t.margin_bytes)} left`;
  if (row.growth_bytes_per_s === null) return `${label}: ${room}; ${NO_ESTIMATE_TEXT}.`;
  if (row.growth_bytes_per_s <= 0) return `${label}: ${room}; not growing.`;
  return `${label}: ${room}; ${trackers.rangeText(row.node, t.name, nowMs)}.`;
}

/** The cell and tooltip of one node. */
export function fillView(row: NodeDiskFillRow, trackers: DiskFillTrackers, nowMs: number): FillView {
  if (!row.supported) return { text: EM_DASH, level: 'none', lines: [row.reason ?? 'No estimate for this node.'] };
  const lines = row.targets.map((t) => targetLine(row, t, trackers, nowMs));
  if (row.growth_bytes_per_s !== null) {
    lines.push(
      row.growth_bytes_per_s > 0
        ? `The used space grows by ${formatGrowthPerHour(row.growth_bytes_per_s)} (from the recent samples).`
        : `The used space is not growing (${row.growth_bytes_per_s < 0 ? `down ${formatGrowthPerHour(row.growth_bytes_per_s)}` : 'flat'}).`,
    );
  }
  const crossed = row.targets.filter((t) => t.crossed);
  const headline = row.headline === null ? undefined : find(row, row.headline);
  if (!headline) return { text: `above the ${targetLabel('flood')}`, level: 'crit', lines };
  const lastCrossed = crossed[crossed.length - 1];
  const prefix = lastCrossed ? `above ${lastCrossed.name}; ` : '';
  const level: FillLevel = headline.name === 'flood' || crossed.length > 0 ? 'crit' : headline.name === 'high' ? 'warn' : 'ok';
  if (row.growth_bytes_per_s === null) return { text: `${prefix}${headline.name}: ${NO_ESTIMATE_TEXT}`, level: crossed.length > 0 ? level : 'none', lines };
  if (row.growth_bytes_per_s <= 0) return { text: `${prefix}not growing`, level: crossed.length > 0 ? level : 'none', lines };
  const range = trackers.rangeText(row.node, headline.name, nowMs);
  if (range === NO_ESTIMATE_TEXT) return { text: `${prefix}${headline.name}: ${NO_ESTIMATE_TEXT}`, level: crossed.length > 0 ? level : 'none', lines };
  return { text: `${prefix}${headline.name} in ${range}`, level, lines };
}

/** The rows of an answer keyed by name. */
export function fillMap(resp: Pick<NodeDiskFillResponse, 'nodes'> | null | undefined): ReadonlyMap<string, NodeDiskFillRow> {
  return new Map((resp?.nodes ?? []).map((n) => [n.node, n]));
}

export const FILL_HINT =
  'Time until the data disk of the node reaches a watermark, as a range that narrows while the estimates agree. The headline is the nearest watermark that is not crossed yet (low, then high, then flood stage); hover for all three. ' +
  'The thresholds are the ones Elasticsearch reports for the node (percentages and maximum headroom already applied), compared with the available space, as the allocation deciders do. ' +
  'The growth is the change of the used space (total minus available) over the samples of the last five minutes, using the time stamps of the node; it is taken while this screen is open, so right after opening there is no estimate ("cannot estimate yet" until three estimates agree enough to give a range). ' +
  'The growth of one node can jump when shards are relocated to or from it, and merges and recoveries need temporary extra space, so the real limit can come earlier. A node above a watermark says so instead of giving an estimate; a disk that is not growing has none. ' +
  'Not calculated for frozen nodes: a node with the frozen role shows a dash.';
