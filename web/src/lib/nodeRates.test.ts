import { describe, expect, it } from 'vitest';
import type { NodeRateRow } from '../api-types/NodeRateRow';
import { nodeRateCell, nodeRateMap, nodeRateTitle } from './nodeRates';
import { formatBareRate } from './rates';

const row = (node: string, indexing: number | null, search: number | null, share: number | null): NodeRateRow => ({
  node,
  indexing_per_s: indexing,
  search_per_s: search,
  indexing_share_percent: share,
  indexing_deviation_percent: null,
});

describe('node rates merged by name', () => {
  const map = nodeRateMap({ nodes: [row('data-1', 120.5, 3, 80), row('data-2', 30, null, 20), row('cold-1', 0, 0, 0)] });

  it('finds a node by its name only', () => {
    expect(map.size).toBe(3);
    expect(nodeRateCell(map, 'data-1')).toEqual({ indexing: 120.5, search: 3, barPercent: 80, share: 80 });
    expect(nodeRateCell(map, 'data-2').search).toBeNull();
    expect(nodeRateCell(map, 'cold-1').indexing).toBe(0);
  });

  it('gives dashes for an unknown node or no answer', () => {
    for (const cell of [nodeRateCell(map, 'data-9'), nodeRateCell(nodeRateMap(null), 'data-1')]) {
      expect(cell).toEqual({ indexing: null, search: null, barPercent: 0, share: null });
    }
    expect(nodeRateMap(undefined).size).toBe(0);
  });

  it('clamps the bar and ignores a missing share', () => {
    const m = nodeRateMap({ nodes: [row('a', 1, 1, 140), row('b', 1, 1, null), row('c', 1, 1, -5)] });
    expect(nodeRateCell(m, 'a').barPercent).toBe(100);
    expect(nodeRateCell(m, 'b').barPercent).toBe(0);
    expect(nodeRateCell(m, 'c').barPercent).toBe(0);
  });

  it('explains the source in the tooltip, also while the rate is unknown', () => {
    expect(nodeRateTitle('indexing', nodeRateCell(map, 'data-1'))).toMatch(/approximation.*80% of the cluster indexing/);
    expect(nodeRateTitle('search', nodeRateCell(map, 'data-1'))).not.toMatch(/cluster indexing/);
    expect(nodeRateTitle('indexing', nodeRateCell(map, 'nope'))).toMatch(/second refresh/);
  });
});

describe('formatBareRate', () => {
  it('formats a rate for a column that says /s in its header', () => {
    expect(formatBareRate(null)).toBe('—');
    expect(formatBareRate(-1)).toBe('—');
    expect(formatBareRate(0)).toBe('0');
    expect(formatBareRate(0.04)).toBe('<0.1');
    expect(formatBareRate(3.44)).toBe('3.4');
    expect(formatBareRate(1234)).toBe('1.2k');
  });
});
