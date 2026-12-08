import { describe, expect, it } from 'vitest';
import type { NodeNetworkRow } from '../api-types/NodeNetworkRow';
import { EM_DASH } from './format';
import { NET_HINT, formatByteRate, isNetMode, isNetSort, netCell, netColumnLabels, netMap, netSortParam, netTitle, netUnavailableText } from './nodeNetwork';

const row = (node: string, over: Partial<NodeNetworkRow> = {}): NodeNetworkRow => ({
  node,
  available: true,
  rx_per_s: 1024,
  tx_per_s: 2048,
  rx_total: 5 * 1024 * 1024,
  tx_total: 3 * 1024,
  ...over,
});

describe('formatByteRate', () => {
  it('shows binary units per second, zero as 0 B/s, and a dash while unknown', () => {
    expect(formatByteRate(1536)).toBe('1.50 KB/s');
    expect(formatByteRate(0)).toBe('0 B/s');
    expect(formatByteRate(0.2)).toBe('0 B/s');
    expect(formatByteRate(3 * 1024 * 1024)).toBe('3.00 MB/s');
    for (const bad of [null, undefined, Number.NaN, -1]) expect(formatByteRate(bad)).toBe(EM_DASH);
  });
});

describe('node cells merged by name', () => {
  const map = netMap({
    nodes: [row('hot-1'), row('solo', { available: false, rx_per_s: null, tx_per_s: null, rx_total: null, tx_total: null })],
  });

  it('formats rates and totals of an available node', () => {
    expect(netCell(map, 'hot-1')).toEqual({ available: true, rx: '1.00 KB/s', tx: '2.00 KB/s', rxTotal: '5.00 MB', txTotal: '3.00 KB' });
  });

  it('gives dashes, never zeros, for an unavailable or unknown node', () => {
    for (const cell of [netCell(map, 'solo'), netCell(map, 'ghost'), netCell(netMap(null), 'hot-1')]) {
      expect(cell).toEqual({ available: false, rx: EM_DASH, tx: EM_DASH, rxTotal: EM_DASH, txTotal: EM_DASH });
    }
  });

  it('keeps a measured zero as 0 B/s', () => {
    const m = netMap({ nodes: [row('idle', { rx_per_s: 0, tx_per_s: 0 })] });
    expect(netCell(m, 'idle').rx).toBe('0 B/s');
  });
});

describe('texts and keys', () => {
  it('explains why a node has no figure, per kind', () => {
    expect(netUnavailableText('transport')).toMatch(/single node/);
    expect(netUnavailableText('http')).toMatch(/routes/);
    expect(netTitle('http', 'rx', row('a', { available: false }), true)).toBe(netUnavailableText('http'));
  });

  it('says a rate is not known before the second sample and after a reset', () => {
    expect(netTitle('transport', 'rx', row('a', { rx_per_s: null }), false)).toMatch(/not known yet/);
    expect(netTitle('transport', 'tx', row('a'), true)).toMatch(/averaged/);
    expect(netTitle('transport', 'tx', undefined, true)).toMatch(/No figure/);
  });

  it('labels the columns of each kind and names the mode of the sort', () => {
    expect(netColumnLabels('transport').rx).toBe('Net in/s');
    expect(netColumnLabels('http').txTotal).toBe('HTTP out total');
    expect(netSortParam('off')).toBeUndefined();
    expect(netSortParam('http')).toBe('http');
    expect(isNetSort('net_tx_total')).toBe(true);
    expect(isNetSort('disk')).toBe(false);
    expect(isNetMode('http') && isNetMode('off') && isNetMode('transport')).toBe(true);
    expect(isNetMode('tcp')).toBe(false);
  });
});

describe('the figure hints', () => {
  it('state what the HTTP counters hold (bodies only, measured) and carry no disclaimer', () => {
    expect(NET_HINT.http).toMatch(/bodies only/);
    expect(NET_HINT.http).toMatch(/do not include HTTP headers or TLS overhead/);
    for (const k of ['http', 'transport'] as const) expect(NET_HINT[k]).not.toMatch(/not verified|not tested|unverified/i);
  });
});
