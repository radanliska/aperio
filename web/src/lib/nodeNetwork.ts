/**
 * Network traffic per node: merges the answer of `GET node-network` into the rows of the Nodes
 * table (and the node cards of Relocating) by node NAME, and formats the figures. Pure, no DOM and
 * no Svelte.
 *
 * Two kinds: `transport` is the traffic between the nodes of the cluster, `http` is the
 * client-facing traffic (the payload of the requests and responses, summed over all routes; whether
 * headers or TLS overhead are in the figure is not known, so the UI calls it the HTTP payload).
 */
import type { NodeNetworkResponse } from '../api-types/NodeNetworkResponse';
import type { NodeNetworkRow } from '../api-types/NodeNetworkRow';
import { EM_DASH, formatBytes } from './format';

export type NetKind = 'transport' | 'http';

/** What the segmented control chooses: nothing, or one of the two kinds. */
export type NetMode = 'off' | NetKind;

export const NET_MODES: ReadonlyArray<{ id: NetMode; label: string; title: string }> = [
  { id: 'off', label: 'Off', title: 'Do not read the network counters' },
  { id: 'transport', label: 'Node-to-node', title: 'Traffic between the nodes of the cluster (transport layer)' },
  { id: 'http', label: 'Client HTTP', title: 'Traffic with clients (HTTP payload of requests and responses)' },
];

/** The two sort keys of the rate columns and the two of the totals, per direction. */
export const NET_SORT_KEYS = ['net_rx', 'net_tx', 'net_rx_total', 'net_tx_total'] as const;

export function isNetMode(v: unknown): v is NetMode {
  return v === 'off' || v === 'transport' || v === 'http';
}

export type NetMap = ReadonlyMap<string, NodeNetworkRow>;

/** The node rows of an answer keyed by name (empty for no answer). */
export function netMap(resp: Pick<NodeNetworkResponse, 'nodes'> | null | undefined): NetMap {
  const out = new Map<string, NodeNetworkRow>();
  for (const n of resp?.nodes ?? []) out.set(n.node, n);
  return out;
}

/** `1.5 MB/s`, `0 B/s`, a dash while unknown. Binary units, like the byte figures elsewhere. */
export function formatByteRate(perS: number | null | undefined): string {
  if (perS === null || perS === undefined || !Number.isFinite(perS) || perS < 0) return EM_DASH;
  if (perS < 0.5) return '0 B/s';
  return `${formatBytes(perS)}/s`;
}

export interface NetCell {
  /** False when the node reports no figure of this kind (shown as a dash, never as 0). */
  available: boolean;
  rx: string;
  tx: string;
  rxTotal: string;
  txTotal: string;
}

const NONE: NetCell = { available: false, rx: EM_DASH, tx: EM_DASH, rxTotal: EM_DASH, txTotal: EM_DASH };

/** The cells of the node named `name`; dashes for an unknown node. */
export function netCell(map: NetMap, name: string): NetCell {
  const r = map.get(name);
  if (!r || !r.available) return NONE;
  return {
    available: true,
    rx: formatByteRate(r.rx_per_s),
    tx: formatByteRate(r.tx_per_s),
    rxTotal: formatBytes(r.rx_total),
    txTotal: formatBytes(r.tx_total),
  };
}

/** The label of the group the columns belong to: "Node-to-node" or "HTTP payload". */
export function netGroupLabel(kind: NetKind): string {
  return kind === 'transport' ? 'Node-to-node' : 'HTTP payload';
}

/** Header labels of the four columns. */
export function netColumnLabels(kind: NetKind): { rx: string; tx: string; rxTotal: string; txTotal: string } {
  const g = kind === 'transport' ? 'Net' : 'HTTP';
  return { rx: `${g} in/s`, tx: `${g} out/s`, rxTotal: `${g} in total`, txTotal: `${g} out total` };
}

/** Why a node shows a dash, for the tooltip. */
export function netUnavailableText(kind: NetKind): string {
  return kind === 'transport'
    ? 'No node-to-node traffic is reported: a single node has no peers, so its counters stay at zero.'
    : 'This node reports no HTTP routes (an Elasticsearch version that does not list them, or no request has reached it yet).';
}

/** Tooltip of a rate cell. */
export function netTitle(kind: NetKind, dir: 'rx' | 'tx', row: NodeNetworkRow | undefined, ready: boolean): string {
  if (!row) return 'No figure for this node yet.';
  if (!row.available) return netUnavailableText(kind);
  const what =
    kind === 'transport'
      ? dir === 'rx'
        ? 'Bytes received from other nodes per second'
        : 'Bytes sent to other nodes per second'
      : dir === 'rx'
        ? 'HTTP request payload received from clients, bytes per second'
        : 'HTTP response payload sent to clients, bytes per second';
  if (!ready || (dir === 'rx' ? row.rx_per_s : row.tx_per_s) === null) {
    return `${what}: not known yet. Rates appear after the second refresh, and after a node restart (its counters start over).`;
  }
  return `${what}, averaged over the last samples of the node counters (an approximation).`;
}

/** The note under the toolbar that explains the figures of a kind. */
export const NET_HINT: Record<NetKind, string> = {
  transport:
    'Node-to-node: the bytes each node received from and sent to the other nodes of the cluster over the transport layer (shard recoveries, replication, and search coordination). The rates are averaged over the last samples of the counters, taken while this screen is open (a dash until the second refresh; a node that restarted starts over). The totals count since the node started. A single node shows a dash: it has no peers.',
  http:
    'Client HTTP: the bytes of the payload of the requests the node received and of the responses it sent, summed over all routes since the node started (a route is listed after its first request). It is the bodies only: the counters do not include HTTP headers or TLS overhead (checked on Elasticsearch 8.19 and 9.3: the counters grew by exactly the body size of each request and response). The rates are averaged over the last samples of the counters (a dash until the second refresh; a node that restarted starts over). A dash in the column means the node lists no routes.',
};

/** The node-to-node column sort keys of a kind are the same; the server picks the source with `net=`. */
export function netSortParam(mode: NetMode): NetKind | undefined {
  return mode === 'off' ? undefined : mode;
}

/** True when `sort` orders by a network figure. */
export function isNetSort(sort: string): boolean {
  return (NET_SORT_KEYS as readonly string[]).includes(sort);
}
