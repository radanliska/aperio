import { describe, expect, it } from 'vitest';
import type { HealthCheckCounts } from '../api-types/HealthCheckCounts';
import type { HealthCheckItem } from '../api-types/HealthCheckItem';
import type { HealthCheckStatus } from '../api-types/HealthCheckStatus';
import {
  CHECKS,
  FILTERS,
  HIDDEN_KEY,
  HINT_INTRO,
  MIN_REFRESH_MS,
  STATUS_ORDER,
  checkTitle,
  countStatuses,
  disabledText,
  filterChecks,
  filterCount,
  filterLabel,
  hiddenCount,
  hiddenLine,
  hideToggleLabel,
  hintLines,
  linkHref,
  linkLabel,
  loadHidden,
  overallStatus,
  refreshIntervalMs,
  saveHidden,
  sortChecks,
  statusLabel,
  statusRank,
  summaryText,
  toggleHidden,
  visibleChecks,
  whyText,
  needsLines,
} from './healthcheck';

const item = (id: string, title: string, status: HealthCheckStatus): HealthCheckItem => ({ id, title, status, summary: '' });
const counts = (o: Partial<HealthCheckCounts> = {}): HealthCheckCounts => ({ ok: 0, warning: 0, critical: 0, not_checked: 0, not_used: 0, ...o });

describe('status order and labels', () => {
  it('ranks critical first and treats not checked as worse than OK', () => {
    expect(STATUS_ORDER[0]).toBe('critical');
    expect(statusRank('not_checked')).toBeLessThan(statusRank('ok'));
    expect(statusRank('warning')).toBeLessThan(statusRank('not_checked'));
  });

  it('puts "all" in front of the status chips', () => {
    expect(FILTERS[0]).toBe('all');
    expect(FILTERS.slice(1)).toEqual([...STATUS_ORDER]);
  });

  it('labels statuses and filters', () => {
    expect(statusLabel('not_checked')).toBe('Not checked');
    expect(statusLabel('ok')).toBe('OK');
    expect(filterLabel('all')).toBe('All');
    expect(filterLabel('not_used')).toBe('Not used');
  });
});

describe('sorting, filtering, counting', () => {
  const list = [item('a', 'Zeta', 'ok'), item('b', 'Beta', 'warning'), item('c', 'Alpha', 'warning'), item('d', 'Gamma', 'critical')];

  it('sorts by severity, then by title, without changing the input', () => {
    const sorted = sortChecks(list);
    expect(sorted.map((c) => c.id)).toEqual(['d', 'c', 'b', 'a']);
    expect(list.map((c) => c.id)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('filters by status and returns a copy for "all"', () => {
    expect(filterChecks(list, 'warning').map((c) => c.id)).toEqual(['b', 'c']);
    const all = filterChecks(list, 'all');
    expect(all).toEqual(list);
    expect(all).not.toBe(list);
  });

  it('counts statuses', () => {
    expect(countStatuses(list)).toEqual(counts({ ok: 1, warning: 2, critical: 1 }));
    expect(countStatuses([])).toEqual(counts());
  });

  it('gives the number behind a filter chip', () => {
    const c = counts({ ok: 3, warning: 2, not_used: 1 });
    expect(filterCount(c, 'all')).toBe(6);
    expect(filterCount(c, 'warning')).toBe(2);
    expect(filterCount(c, 'critical')).toBe(0);
  });
});

describe('summary and overall status', () => {
  it('writes the summary with plurals and leaves out empty statuses', () => {
    expect(summaryText(counts({ critical: 3, warning: 5, ok: 10, not_checked: 2 }))).toBe('3 critical, 5 warnings, 10 OK, 2 not checked');
    expect(summaryText(counts({ warning: 1 }))).toBe('1 warning');
    expect(summaryText(counts({ ok: 4, not_used: 2 }))).toBe('4 OK, 2 not used');
  });

  it('says that no check ran for empty counts', () => {
    expect(summaryText(counts())).toBe('No check ran');
  });

  it('takes the worst verdict as the overall status', () => {
    expect(overallStatus(counts({ critical: 1, warning: 2, ok: 5 }))).toBe('critical');
    expect(overallStatus(counts({ warning: 1, ok: 5 }))).toBe('warning');
    expect(overallStatus(counts({ ok: 1, not_checked: 4 }))).toBe('ok');
  });

  it('never reports OK when nothing passed', () => {
    expect(overallStatus(counts({ not_checked: 2 }))).toBe('not_checked');
    expect(overallStatus(counts({ not_used: 2 }))).toBe('not_used');
  });
});

describe('why text, links, refresh', () => {
  it('has a sentence for known ids and an empty text for unknown ones', () => {
    expect(whyText('unassigned_shards')).not.toBe('');
    expect(whyText('license')).toContain('license');
    expect(whyText('nope')).toBe('');
  });

  it('labels links with the screen name and falls back to the tab id', () => {
    expect(linkLabel({ tab: 'ops' })).toBe('Open Performance');
    expect(linkLabel({ tab: 'grid' })).toBe('Open Overview');
    expect(linkLabel({ tab: 'mystery' })).toBe('Open mystery');
  });

  it('builds the route of a link, encoding cluster and argument', () => {
    expect(linkHref('prod', { tab: 'nodes' })).toBe('#/c/prod/nodes');
    expect(linkHref('a b', { tab: 'ilm', arg: 'my/policy' })).toBe('#/c/a%20b/ilm/my%2Fpolicy');
  });

  it('never refreshes faster than the minimum and keeps "off" at 0', () => {
    expect(refreshIntervalMs(0)).toBe(0);
    expect(refreshIntervalMs(5000)).toBe(MIN_REFRESH_MS);
    expect(refreshIntervalMs(120_000)).toBe(120_000);
  });
});

// Every id the server can run (`ap_config::HEALTH_CHECK_IDS`), kept here as a literal so a new
// check cannot be added on one side only.
const SERVER_IDS = [
  'cluster_status', 'unassigned_shards', 'disk_watermarks', 'shards_per_node', 'shards_per_heap', 'tiny_shards', 'huge_shards',
  'zero_replicas', 'heap', 'cpu', 'master_nodes', 'versions', 'pending_tasks', 'thread_pool_rejections', 'indexing_pressure',
  'file_descriptors', 'circuit_breakers', 'read_only_blocks', 'allocation_settings', 'ilm', 'ilm_unmanaged', 'slm', 'license',
  'total_fields_limit', 'upgrade_deprecations', 'datastream_dated_names',
];

describe('the hint covers every check', () => {
  it('has a title and one sentence for every id of the server, and nothing else', () => {
    expect(CHECKS.map((c) => c.id).sort()).toEqual([...SERVER_IDS].sort());
    for (const c of CHECKS) {
      expect(c.title).not.toBe('');
      expect(c.why).toMatch(/\.$/);
      expect(whyText(c.id)).toBe(c.why);
    }
  });

  it('lists every check once, with its title and sentence', () => {
    const lines = hintLines();
    expect(lines.map((l) => l.id)).toEqual(CHECKS.map((c) => c.id));
    expect(new Set(lines.map((l) => l.id)).size).toBe(SERVER_IDS.length);
    expect(lines.find((l) => l.id === 'total_fields_limit')?.why).toContain('field limit');
    expect(HINT_INTRO).toContain('never as OK');
  });

  it('explains the consequence of dated data stream names and points to the Data Streams screen', () => {
    const dated = hintLines().find((l) => l.id === 'datastream_dated_names');
    expect(dated?.title).toBe('Dated data stream names');
    expect(dated?.why).toContain('backing indices, shards, mappings, and ILM state');
    expect(dated?.why).toContain('master');
    expect(dated?.why).toContain('forecast is only an estimate');
    expect(dated?.why).toContain('grows without limit');
    expect(dated?.why).toContain('ILM deletes whole streams');
    expect(checkTitle('datastream_dated_names')).toBe('Dated data stream names');
    expect(disabledText(['datastream_dated_names'])).toBe('Disabled by configuration: Dated data stream names');
    expect(linkLabel({ tab: 'datastreams' })).toBe('Open Data Streams');
    expect(linkHref('prod', { tab: 'datastreams' })).toBe('#/c/prod/datastreams');
  });

  it('names a disabled check by its title and keeps an unknown id as it is', () => {
    expect(checkTitle('tiny_shards')).toBe('Many tiny shards');
    expect(checkTitle('zzz')).toBe('zzz');
    expect(disabledText([])).toBe('');
    expect(disabledText(['tiny_shards', 'license'])).toBe('Disabled by configuration: Many tiny shards, License');
  });
});

describe('hiding checks in the browser', () => {
  const list = [item('a', 'A', 'critical'), item('b', 'B', 'warning'), item('c', 'C', 'ok'), item('d', 'D', 'ok')];

  it('toggles an id on and off', () => {
    expect(toggleHidden([], 'a')).toEqual(['a']);
    expect(toggleHidden(['a', 'b'], 'a')).toEqual(['b']);
  });

  it('leaves hidden checks out of the list, the counts, and the filter counts', () => {
    const shown = visibleChecks(list, ['a', 'c']);
    expect(shown.map((c) => c.id)).toEqual(['b', 'd']);
    const c = countStatuses(shown);
    expect(c).toEqual(counts({ warning: 1, ok: 1 }));
    expect(summaryText(c)).toBe('1 warning, 1 OK');
    expect(filterCount(c, 'all')).toBe(2);
    expect(filterCount(c, 'critical')).toBe(0);
    expect(filterChecks(shown, 'ok').map((x) => x.id)).toEqual(['d']);
  });

  it('counts only hidden ids that exist in the answer', () => {
    expect(hiddenCount(list, ['a', 'gone'])).toBe(1);
    expect(hiddenCount(list, [])).toBe(0);
    expect(visibleChecks(list, [])).toHaveLength(4);
  });

  it('words the toggle and the restore line', () => {
    expect(hideToggleLabel(false)).toBe('Hide this check');
    expect(hideToggleLabel(true)).toBe('Show again');
    expect(hiddenLine(1)).toBe('1 check hidden:');
    expect(hiddenLine(3)).toBe('3 checks hidden:');
  });

  it('keeps the choice in the storage and reads it back', () => {
    const store = new Map<string, string>();
    const storage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) };
    expect(saveHidden(['a', 'b'], storage)).toBe(true);
    expect(store.get(HIDDEN_KEY)).toBe('["a","b"]');
    expect(loadHidden(storage)).toEqual(['a', 'b']);
  });

  it('survives a storage that throws, is missing, or holds garbage', () => {
    const throwing = {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadHidden(throwing)).toEqual([]);
    expect(saveHidden(['a'], throwing)).toBe(false);
    expect(loadHidden(null)).toEqual([]);
    expect(saveHidden(['a'], null)).toBe(false);
    expect(loadHidden({ getItem: () => 'not json' })).toEqual([]);
    expect(loadHidden({ getItem: () => '{"a":1}' })).toEqual([]);
    expect(loadHidden({ getItem: () => '["a",3,"a","b"]' })).toEqual(['a', 'b']);
  });
});

describe('the guidance of a refused check', () => {
  it('shows both variants for every call', () => {
    expect(needsLines(undefined)).toEqual([]);
    expect(needsLines([])).toEqual([]);
    const lines = needsLines([
      { call: 'GET _slm/policy', privilege: 'the cluster privilege "read_slm"', action: 'cluster:admin/slm/get' },
      { call: 'GET _slm/status', privilege: 'the cluster privilege "read_slm"', action: 'cluster:admin/slm/status' },
    ]);
    expect(lines[0]).toBe('Needs:');
    expect(lines[1]).toBe(
      'GET _slm/policy: Elastic with security: the cluster privilege "read_slm". ReadonlyREST: allow the action cluster:admin/slm/get.',
    );
    expect(lines).toHaveLength(3);
  });
});
