import { describe, expect, it, vi } from 'vitest';
import type { AllocationRow } from '../api-types/AllocationRow';
import type { Finding } from '../api-types/Finding';
import type { PlannedMove } from '../api-types/PlannedMove';
import type { PlannedReasonsResponse } from '../api-types/PlannedReasonsResponse';
import {
  MAX_REASONS,
  TEXT,
  blockedByEnable,
  blockedItems,
  blockedNotices,
  moveKey,
  reasonView,
  reasonsParam,
  rowsByKey,
} from './plannedReasons';
import { PlannedReasons } from './plannedReasons.svelte';

function finding(over: Partial<Finding> = {}): Finding {
  return {
    code: 'undesired_waiting',
    uncertainty: 'U4',
    decider: null,
    part: 'info',
    setting: null,
    setting_value: null,
    setting_scope: null,
    params: [],
    nodes: 0,
    nodes_sole: 0,
    nodes_total: 0,
    raw: null,
    ...over,
  } as Finding;
}

function row(index: string, findings: Finding[], over: Partial<AllocationRow> = {}): AllocationRow {
  return {
    index,
    shard: 0,
    primary: true,
    state: 'STARTED',
    kind: 'undesired',
    node: null,
    desired: null,
    unassigned_reason: null,
    explained: true,
    explain_error: null,
    unassigned_details: null,
    last_allocation_status: null,
    advice: { verdict: 'balanced', findings },
    nodes_total: 0,
    node_groups: [],
    groups_truncated: false,
    ...over,
  };
}

const move = (index: string, shard = 0, primary: boolean | null = true): PlannedMove => ({ index, shard, primary, from: 'a', to: 'b', bytes: null });

describe('the request', () => {
  it('names a move as the server parses it, an unknown copy being the primary', () => {
    expect(moveKey(move('logs-1', 3, true))).toBe('logs-1:3:p');
    expect(moveKey(move('logs-1', 3, false))).toBe('logs-1:3:r');
    expect(moveKey(move('logs-1', 3, null))).toBe('logs-1:3:p');
  });

  it('drops duplicates and never asks for more than the server allows', () => {
    expect(reasonsParam([move('a'), move('a'), move('b', 1, false)])).toBe('a:0:p,b:1:r');
    const many = Array.from({ length: 50 }, (_, i) => move(`i${i}`));
    expect(reasonsParam(many).split(',')).toHaveLength(MAX_REASONS);
  });
});

describe('the cell of a move', () => {
  it('is empty while the answer is on its way', () => {
    expect(reasonView(undefined, false).state).toBe('loading');
  });

  it('says the privilege is missing instead of showing nothing', () => {
    const v = reasonView(undefined, true);
    expect(v.state).toBe('denied');
    expect(v.text).toBe(TEXT.denied);
  });

  it('shows the first finding in words with the finding behind it', () => {
    const f = finding({ code: 'rebalance_concurrent', uncertainty: 'U1', setting: 'cluster.routing.allocation.cluster_concurrent_rebalance' });
    const v = reasonView(row('a', [f]), false);
    expect(v.state).toBe('reason');
    expect(v.finding).toBe(f);
    expect(v.text.length).toBeGreaterThan(5);
    expect(v.raw).toBe(false);
  });

  it('shows the waiting finding as a possibility, not as a fact', () => {
    const v = reasonView(row('a', [finding()]), false);
    expect(v.finding?.uncertainty).toBe('U4');
  });

  it('shows an unknown decider text raw, marked as not in the catalog', () => {
    const f = finding({ code: 'unknown', uncertainty: 'U5', raw: 'some new decider says no' });
    const v = reasonView(row('a', [f]), false);
    expect(v.raw).toBe(true);
    expect(v.text).toBe('not in the catalog: some new decider says no');
  });

  it('says why one row could not be explained', () => {
    const v = reasonView(row('a', [], { explained: false, explain_error: 'Elasticsearch refused it (404): gone' }), false);
    expect(v).toMatchObject({ state: 'failed', text: 'Elasticsearch refused it (404): gone' });
  });

  it('says so when nothing was found, never a bare dash', () => {
    const v = reasonView(row('a', []), false);
    expect(v).toMatchObject({ state: 'clean', text: TEXT.clean });
  });
});

describe('the notice about the enable settings', () => {
  const none = (code: string, setting: string) => finding({ code, setting, setting_value: 'none', setting_scope: 'cluster' });

  it('counts the moves blocked by each setting among the explained ones', () => {
    const rows = [
      row('a', [none('enable_rebalance', 'cluster.routing.rebalance.enable')]),
      row('b', [none('enable_rebalance', 'cluster.routing.rebalance.enable')]),
      row('c', [none('enable_allocation', 'cluster.routing.allocation.enable')]),
      row('d', [finding()]),
      row('e', [], { explained: false }),
    ];
    const { groups, explained } = blockedByEnable(rows);
    expect(explained).toBe(4);
    expect(groups.map((g) => [g.setting, g.count])).toEqual([
      ['cluster.routing.rebalance.enable', 2],
      ['cluster.routing.allocation.enable', 1],
    ]);
    expect(blockedNotices(groups, explained)).toEqual([
      '2 of the 4 planned moves in view are blocked by cluster.routing.rebalance.enable=none.',
      '1 of the 4 planned moves in view are blocked by cluster.routing.allocation.enable=none.',
    ]);
  });

  it('states what was observed live for each setting and carries no disclaimer', () => {
    const help = (rows: AllocationRow[]) => {
      const { groups, explained } = blockedByEnable(rows);
      return blockedItems(groups, explained).map((i) => i.help);
    };
    const none = help([row('a', [finding({ code: 'enable_allocation', setting: 'cluster.routing.allocation.enable', setting_value: 'none', setting_scope: 'cluster' })])]);
    const primaries = help([row('b', [finding({ code: 'enable_allocation', setting: 'cluster.routing.allocation.enable', setting_value: 'primaries', setting_scope: 'cluster' })])]);
    const rebalance = help([row('c', [finding({ code: 'enable_rebalance', setting: 'cluster.routing.rebalance.enable', setting_value: 'none', setting_scope: 'cluster' })])]);
    expect(none[0]).toMatch(/does not carry them out while this setting is on/);
    expect(none[0]).toMatch(/live check/);
    expect(primaries[0]).toMatch(/only primary copies/);
    expect(rebalance[0]).toMatch(/forced to make/);
    for (const h of [none[0]!, primaries[0]!, rebalance[0]!]) expect(h).not.toMatch(/not been verified|not verified|unverified|not tested/i);
  });

  it('is silent when no move is blocked by one', () => {
    const rows = [row('a', [finding()]), row('b', [finding({ code: 'rebalance_concurrent', setting: 'cluster.routing.allocation.cluster_concurrent_rebalance' })])];
    expect(blockedByEnable(rows).groups).toEqual([]);
  });
});

describe('the source', () => {
  const answer = (rows: AllocationRow[], over: Partial<PlannedReasonsResponse['explain']> = {}): PlannedReasonsResponse => ({
    taken_at: 1,
    explain: { available: true, reason: null, explained: rows.length, failed: 0, cached: 0, ...over },
    rows,
  });

  it('asks only about the moves in view and not again while the answer is fresh', async () => {
    const get = vi.fn(async (_url: string, params?: Record<string, string | number | boolean | undefined>) => {
      const keys = String(params?.moves).split(',');
      return answer(keys.map((k) => row(k.split(':')[0]!, [finding()])));
    });
    const src = new PlannedReasons('api/c/x', get as never);
    src.setVisible([move('a'), move('b')], 0);
    await vi.waitFor(() => expect(src.rows.size).toBe(2));
    expect(get).toHaveBeenCalledTimes(1);
    expect(get.mock.calls[0]![1]).toEqual({ moves: 'a:0:p,b:0:p' });
    // Scrolling to a window with one new move asks for that move only.
    src.setVisible([move('b'), move('c')], 0);
    await vi.waitFor(() => expect(src.rows.size).toBe(3));
    expect(get).toHaveBeenCalledTimes(2);
    expect(get.mock.calls[1]![1]).toEqual({ moves: 'c:0:p' });
    // The same window again asks for nothing.
    src.refresh();
    expect(get).toHaveBeenCalledTimes(2);
    expect(src.view(move('a')).state).toBe('reason');
    src.destroy();
  });

  it('keeps the list alive when the route fails and says so in the cells', async () => {
    const get = vi.fn(async () => {
      throw new Error('boom');
    });
    const src = new PlannedReasons('api/c/x', get as never);
    src.setVisible([move('a')], 0);
    await vi.waitFor(() => expect(src.error).toBe('boom'));
    expect(src.view(move('a'))).toMatchObject({ state: 'failed', text: 'boom' });
    src.destroy();
  });

  it('remembers that the account may not explain', async () => {
    const get = vi.fn(async () =>
      answer([row('a', [], { explained: false, explain_error: 'refused' })], { available: false, explained: 0, failed: 1 }),
    );
    const src = new PlannedReasons('api/c/x', get as never);
    src.setVisible([move('a')], 0);
    await vi.waitFor(() => expect(src.denied).toBe(true));
    expect(src.view(move('a')).state).toBe('denied');
    src.destroy();
  });

  it('indexes the answer by the key the request used', () => {
    expect([...rowsByKey(answer([row('a', []), row('b', [], { primary: false })])).keys()]).toEqual(['a:0:p', 'b:0:r']);
  });
});
