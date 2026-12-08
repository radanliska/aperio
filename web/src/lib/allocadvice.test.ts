import { describe, expect, it } from 'vitest';
import type { AllocationRow } from '../api-types/AllocationRow';
import type { Finding } from '../api-types/Finding';
import type { Uncertainty } from '../api-types/Uncertainty';
import {
  PAGE_SIZE,
  REASON_CODES,
  SERVER_SORTS,
  UNCERTAINTY_HELP,
  UNCERTAINTY_LABEL,
  VERDICT_HELP,
  VERDICT_LABEL,
  allocationParams,
  findingDetail,
  findingFix,
  findingShort,
  headline,
  isServerSort,
  listSummary,
  nodeCountText,
  pageOffsets,
  rangeText,
  reasonText,
  settingLink,
  settingOf,
  sortValue,
  type AllocationView,
} from './allocadvice';

function finding(over: Partial<Finding> = {}): Finding {
  return {
    code: 'filter_require',
    uncertainty: 'U1',
    decider: 'filter',
    part: 'allocate',
    setting: 'index.routing.allocation.require',
    setting_value: null,
    setting_scope: 'index',
    params: [{ name: 'filters', value: '_name:"no-such-node"' }],
    nodes: 8,
    nodes_sole: 4,
    nodes_total: 8,
    seen_live: true,
    raw: null,
    ...over,
  };
}

function row(over: Partial<AllocationRow> = {}): AllocationRow {
  return {
    index: 'logs-1',
    shard: 0,
    primary: true,
    state: 'UNASSIGNED',
    kind: 'unassigned',
    node: null,
    desired: null,
    unassigned_reason: 'INDEX_CREATED',
    explained: true,
    explain_error: null,
    unassigned_details: null,
    last_allocation_status: 'no',
    advice: { verdict: 'blocked', findings: [finding()] },
    nodes_total: 8,
    node_groups: [],
    groups_truncated: false,
    ...over,
  };
}

describe('the wording', () => {
  it('covers every code the catalog emits, with a reason, a meaning, and a fix', () => {
    // The Rust test `every_code_has_wording` checks the other direction (every code of CODES is here).
    expect(REASON_CODES.length).toBeGreaterThanOrEqual(20);
    expect(REASON_CODES).toContain('unknown');
    for (const code of REASON_CODES) {
      const f = finding({ code, part: 'allocate', setting_value: '2' });
      expect(findingShort(f).length, code).toBeGreaterThan(5);
      expect(findingDetail(f).length, code).toBeGreaterThan(10);
      expect(findingFix(f).length, code).toBeGreaterThan(5);
    }
  });

  it('puts the numbers and names of the finding into the sentences', () => {
    const f = finding({ code: 'disk_low', setting: 'cluster.routing.allocation.disk.watermark.low', setting_value: '85%', setting_scope: 'cluster', params: [
      { name: 'required', value: '58.1gb' },
      { name: 'free', value: '44.1gb' },
      { name: 'used', value: '24.9%' },
    ] });
    expect(findingDetail(f)).toContain('58.1gb');
    expect(findingDetail(f)).toContain('44.1gb');
    expect(findingFix(f)).toContain('cluster.routing.allocation.disk.watermark.low');
    expect(findingDetail(finding())).toContain('_name:"no-such-node"');
  });

  it('words a shard level cause differently when the copy must leave', () => {
    const a = finding({ code: 'filter_exclude', part: 'allocate' });
    const r = finding({ code: 'filter_exclude', part: 'remain' });
    expect(findingShort(a)).not.toBe(findingShort(r));
    expect(findingFix(r)).toContain('draining');
  });

  it('says a zero concurrent rebalance limit never rebalances', () => {
    const f = finding({ code: 'rebalance_concurrent', part: 'rebalance', setting: 'cluster.routing.allocation.cluster_concurrent_rebalance', setting_value: '0', setting_scope: 'cluster' });
    expect(findingShort(f)).toContain('zero');
    expect(findingDetail(f)).toContain('never');
  });

  it('shows an unknown text as not in the catalog and suggests nothing', () => {
    const f = finding({ code: 'unknown', uncertainty: 'U5', setting: null, setting_scope: null, params: [], raw: 'the flux capacitor is unhappy' });
    expect(findingShort(f)).toBe('Not in the catalog');
    expect(findingFix(f)).toContain('Read the text of Elasticsearch');
    expect(findingShort(finding({ code: 'a-code-from-the-future' }))).toBe('Not in the catalog');
  });

  it('marks what is inferred', () => {
    expect(findingDetail(finding({ code: 'undesired_waiting' }))).toContain('inferred');
    expect(findingShort(finding({ code: 'reason_code', params: [{ name: 'code', value: 'NODE_LEFT' }] }))).toContain('NODE_LEFT');
    expect(findingDetail(finding({ code: 'reason_code', params: [{ name: 'code', value: 'NODE_LEFT' }] }))).toContain('left the cluster');
  });
});

describe('uncertainty and verdicts', () => {
  const levels: Uncertainty[] = ['U1', 'U2', 'U3', 'U4', 'U5'];
  it('has a label and a help for each level', () => {
    expect(levels.map((u) => UNCERTAINTY_LABEL[u])).toEqual(['Confirmed', 'Very likely', 'Likely', 'Possible', 'Guess']);
    for (const u of levels) expect(UNCERTAINTY_HELP[u]).toContain(UNCERTAINTY_LABEL[u]);
  });
  it('has a label and a help for each verdict', () => {
    for (const v of Object.keys(VERDICT_LABEL) as Array<keyof typeof VERDICT_LABEL>) {
      expect(VERDICT_LABEL[v].length).toBeGreaterThan(3);
      expect(VERDICT_HELP[v].length).toBeGreaterThan(10);
    }
  });
});

describe('node counts', () => {
  it('says how many nodes a cause stops and on how many it is the only one', () => {
    expect(nodeCountText(finding())).toBe('stops 8 of 8 nodes, the only cause on 4');
    expect(nodeCountText(finding({ nodes: 1, nodes_total: 1, nodes_sole: 0 }))).toBe('stops 1 of 1 node');
    expect(nodeCountText(finding({ nodes: 0, nodes_total: 0, nodes_sole: 0 }))).toBe('');
  });
});

describe('the rows', () => {
  it('shows the headline in the reason column, the setting in the setting column', () => {
    const r = row();
    expect(headline(r)?.code).toBe('filter_require');
    expect(reasonText(r)).toBe('A node filter (require) rules out the nodes');
    expect(settingOf(r)).toBe('index.routing.allocation.require');
  });
  it('falls back to the verdict, the error, or a dash', () => {
    expect(reasonText(row({ advice: { verdict: 'balanced', findings: [] } }))).toBe('Balanced');
    expect(reasonText(row({ explained: false, advice: null, explain_error: 'refused' }))).toBe('Could not be explained');
    expect(reasonText(row({ explained: false, advice: null }))).toBe('—');
    expect(settingOf(row({ advice: null }))).toBeNull();
  });
  it('sorts the explained columns by what the page shows', () => {
    expect(sortValue(row(), 'reason')).toBe('A node filter (require) rules out the nodes');
    expect(sortValue(row(), 'uncertainty')).toBe(1);
    expect(sortValue(row({ advice: { verdict: 'blocked', findings: [finding({ uncertainty: 'U5' })] } }), 'uncertainty')).toBe(5);
    expect(sortValue(row(), 'setting')).toBe('index.routing.allocation.require');
    expect(sortValue(row({ explained: false, advice: null }), 'reason')).toBeNull();
    expect(sortValue(row({ advice: null }), 'uncertainty')).toBeNull();
  });
});

describe('links to the settings', () => {
  it('opens the cluster settings editor with the key in its filter', () => {
    const f = finding({ setting: 'cluster.routing.allocation.enable', setting_scope: 'cluster' });
    expect(settingLink('c1', f, 'logs-1')).toBe('#/c/c1/settings?q=cluster.routing.allocation.enable');
  });
  it('opens the settings of the index for an index setting', () => {
    expect(settingLink('c1', finding(), 'logs-1')).toBe('#/c/c1/index/logs-1/settings');
  });
  it('has no link without a setting', () => {
    expect(settingLink('c1', finding({ setting: null, setting_scope: null }), 'logs-1')).toBeNull();
  });
});

describe('the query', () => {
  const view: AllocationView = { index: '', node: '', sort: 'kind', dir: 'asc', offset: 0, pick: null };
  it('leaves empty values out and asks for one explained page', () => {
    expect(allocationParams(view)).toEqual({ limit: PAGE_SIZE, sort: 'kind', dir: 'asc' });
    expect(allocationParams({ ...view, index: ' logs-* ', node: 'hot', offset: 50 })).toEqual({
      limit: PAGE_SIZE,
      offset: 50,
      index: 'logs-*',
      node: 'hot',
      sort: 'kind',
      dir: 'asc',
    });
  });
  it('sends the sort only for the columns the server sorts', () => {
    for (const s of SERVER_SORTS) expect(isServerSort(s)).toBe(true);
    for (const s of ['reason', 'uncertainty', 'setting']) {
      expect(isServerSort(s)).toBe(false);
      expect(allocationParams({ ...view, sort: s, dir: 'desc' })).toEqual({ limit: PAGE_SIZE });
    }
    expect(allocationParams({ ...view, sort: 'node', dir: 'desc' })).toMatchObject({ sort: 'node', dir: 'desc' });
  });
  it('sends the picked shard', () => {
    expect(allocationParams({ ...view, pick: { index: 'a', shard: 3, primary: false } })).toMatchObject({
      pick_index: 'a',
      pick_shard: 3,
      pick_primary: false,
    });
  });
});

describe('paging text', () => {
  it('words the summary and the range', () => {
    expect(listSummary({ total: 1200, matched: 1200, unassigned: 3 })).toBe('1,200 shards, 3 unassigned');
    expect(listSummary({ total: 1200, matched: 40, unassigned: 3 })).toBe('40 of 1,200 shards, 3 unassigned');
    expect(rangeText(0, 25, 80)).toBe('1-25 of 80');
    expect(rangeText(0, 0, 0)).toBe('0 shards');
  });
  it('finds the previous and next pages', () => {
    expect(pageOffsets(0, 25, 80)).toEqual({ prev: null, next: 25 });
    expect(pageOffsets(25, 25, 80)).toEqual({ prev: 0, next: 50 });
    expect(pageOffsets(75, 5, 80)).toEqual({ prev: 50, next: null });
  });
});
