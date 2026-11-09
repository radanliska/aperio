import { describe, expect, it } from 'vitest';
import { activeGroup, activeTabId, buildNav, debugCommands, filterEntries, switcherEntries, type NavTab } from './nav';

const C = {};
const tabs: NavTab[] = [
  { id: 'grid', label: 'Overview', component: C },
  { id: 'nodes', label: 'Nodes', component: C },
  { id: 'indices', label: 'Indices', group: 'inspect', component: C },
  { id: 'cat', label: 'Cat', group: 'inspect', component: C },
  { id: 'analysis', label: 'Analysis', group: 'inspect' },
  { id: 'create-index', label: 'Create index', group: 'work' },
  { id: 'relocating', label: 'Relocating', group: 'ops', component: C },
  { id: 'events', label: 'Events', component: C },
  { id: 'index', label: 'Index', hidden: true, parent: 'indices', component: C },
  { id: 'node', label: 'Node', hidden: true, parent: 'nodes', component: C },
];

describe('buildNav', () => {
  const nav = buildNav(tabs);
  it('keeps flat tabs and puts a group where its first member is', () => {
    expect(nav.map((n) => (n.kind === 'tab' ? n.tab.id : n.id))).toEqual(['grid', 'nodes', 'inspect', 'work', 'ops', 'events']);
  });
  it('lists group members in tab order and flags the screens without a component', () => {
    const g = nav[2];
    expect(g?.kind === 'group' && g.tabs.map((t) => [t.id, t.soon])).toEqual([
      ['indices', false],
      ['cat', false],
      ['analysis', true],
    ]);
  });
  it('never lists hidden detail routes', () => {
    expect(JSON.stringify(nav)).not.toContain('"node"');
  });
});

describe('active route', () => {
  it('maps detail routes to their parent', () => {
    expect(activeTabId(tabs, 'index')).toBe('indices');
    expect(activeTabId(tabs, 'node')).toBe('nodes');
    expect(activeTabId(tabs, 'cat')).toBe('cat');
    expect(activeTabId(tabs, 'nope')).toBeUndefined();
  });
  it('finds the group of a route, also through a detail parent', () => {
    expect(activeGroup(tabs, 'cat')).toBe('inspect');
    expect(activeGroup(tabs, 'index')).toBe('inspect');
    expect(activeGroup(tabs, 'relocating')).toBe('ops');
    expect(activeGroup(tabs, 'node')).toBeUndefined();
    expect(activeGroup(tabs, 'grid')).toBeUndefined();
  });
});

describe('filterEntries', () => {
  const all = switcherEntries(tabs);
  const ids = (q: string) => filterEntries(all, q).map((e) => e.id);
  it('lists every screen for an empty query, hidden ones excluded', () => {
    expect(ids('')).toEqual(['grid', 'nodes', 'indices', 'cat', 'analysis', 'create-index', 'relocating', 'events']);
  });
  it('matches case-insensitively and ranks prefixes first', () => {
    expect(ids('IN')[0]).toBe('indices');
    expect(ids('ind')).toEqual(['indices', 'create-index']);
    expect(ids('index')).toEqual(['create-index']);
  });
  it('matches group names', () => {
    expect(ids('inspect')).toEqual(['indices', 'cat', 'analysis']);
    expect(ids('cluster operations')).toEqual(['relocating']);
  });
  it('matches subsequences after substrings', () => {
    expect(ids('crtidx')).toEqual(['create-index']);
    expect(ids('ovw')).toEqual(['grid']);
    expect(ids('zzz')).toEqual([]);
  });
});

describe('debugCommands', () => {
  it('offers nothing before the status is known or when the runtime toggle is forbidden', () => {
    expect(debugCommands(null)).toEqual([]);
    expect(debugCommands({ enabled: false, allow_runtime_toggle: false })).toEqual([]);
    expect(debugCommands({ enabled: true, allow_runtime_toggle: false })).toEqual([]);
  });
  it('offers switching on while off and switching off while on', () => {
    expect(debugCommands({ enabled: false, allow_runtime_toggle: true }).map((e) => e.id)).toEqual(['debug-on']);
    expect(debugCommands({ enabled: true, allow_runtime_toggle: true }).map((e) => e.id)).toEqual(['debug-off']);
  });
  it('finds a command by its words', () => {
    const e = debugCommands({ enabled: false, allow_runtime_toggle: true });
    expect(filterEntries(e, 'debug')[0]?.id).toBe('debug-on');
  });
});
