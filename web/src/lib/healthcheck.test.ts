import { describe, expect, it } from 'vitest';
import type { HealthCheckCounts } from '../api-types/HealthCheckCounts';
import type { HealthCheckItem } from '../api-types/HealthCheckItem';
import type { HealthCheckStatus } from '../api-types/HealthCheckStatus';
import {
  FILTERS,
  MIN_REFRESH_MS,
  STATUS_ORDER,
  countStatuses,
  filterChecks,
  filterCount,
  filterLabel,
  linkHref,
  linkLabel,
  overallStatus,
  refreshIntervalMs,
  sortChecks,
  statusLabel,
  statusRank,
  summaryText,
  whyText,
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
    expect(linkLabel({ tab: 'ops' })).toBe('Open Tasks and thread pools');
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
