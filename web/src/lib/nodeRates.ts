/**
 * Merges the node rates of `GET rates` into the rows of the Nodes table by node NAME. The rates
 * come from one cheap request per refresh (all nodes, a few hundred names at most); a row looks
 * its node up only when it is rendered, so only the rows of the current window are ever merged.
 * Pure, no DOM and no Svelte.
 */
import type { NodeRateRow } from '../api-types/NodeRateRow';
import type { RatesResponse } from '../api-types/RatesResponse';
import { rateBarWidth } from './rates';

export type NodeRateMap = ReadonlyMap<string, NodeRateRow>;

/** The node rows of a rates answer keyed by name (empty for no answer). */
export function nodeRateMap(resp: Pick<RatesResponse, 'nodes'> | null | undefined): NodeRateMap {
  const out = new Map<string, NodeRateRow>();
  for (const n of resp?.nodes ?? []) out.set(n.node, n);
  return out;
}

export interface NodeRateCell {
  /** Docs/s, null until the second sample (and for a node the rates do not know). */
  indexing: number | null;
  /** Queries/s, null as above. */
  search: number | null;
  /** The share of the cluster indexing rate in percent, for the small bar; 0 when unknown. */
  barPercent: number;
  /** The share as a number for the tooltip, null when unknown. */
  share: number | null;
}

const NONE: NodeRateCell = { indexing: null, search: null, barPercent: 0, share: null };

/** The rate cell of the node named `name`. */
export function nodeRateCell(map: NodeRateMap, name: string): NodeRateCell {
  const r = map.get(name);
  if (!r) return NONE;
  return {
    indexing: r.indexing_per_s,
    search: r.search_per_s,
    barPercent: rateBarWidth(r.indexing_share_percent, 100),
    share: r.indexing_share_percent,
  };
}

/** Tooltip of a rate cell: what the figure is and how it was obtained. */
export function nodeRateTitle(kind: 'indexing' | 'search', cell: NodeRateCell): string {
  const what = kind === 'indexing' ? 'Documents indexed per second' : 'Search queries per second';
  const value = kind === 'indexing' ? cell.indexing : cell.search;
  if (value === null) return `${what}: not known yet. Rates appear after the second refresh.`;
  const share = kind === 'indexing' && cell.share !== null ? ` This node carries ${cell.share < 10 ? cell.share.toFixed(1) : Math.round(cell.share)}% of the cluster indexing.` : '';
  return `${what}, averaged over the last samples of the node counters (an approximation).${share}`;
}
