import { describe, expect, it } from 'vitest';
import { buildNav, defaultIndex } from './nav';
import { tabs, visibleTabs } from './tabs';

describe('visibleTabs', () => {
  it('lists Diagnostics only while debug mode is on', () => {
    expect(visibleTabs(false).some((t) => t.id === 'diagnostics')).toBe(false);
    expect(visibleTabs(true).some((t) => t.id === 'diagnostics')).toBe(true);
  });
  it('keeps the route registered so a direct visit can show the hint', () => {
    expect(tabs.find((t) => t.id === 'diagnostics')?.debugOnly).toBe(true);
  });
  it('hides nothing else', () => {
    expect(visibleTabs(false).length).toBe(tabs.length - 1);
  });
});

function groupTabs(id: string) {
  const group = buildNav(visibleTabs(false)).find((n) => n.kind === 'group' && n.id === id);
  if (group?.kind !== 'group') throw new Error(`no group ${id}`);
  return group.tabs;
}

describe('menu groups', () => {
  it('Data lists its screens by task and opens on Indices', () => {
    const t = groupTabs('data');
    expect(t.map((x) => x.label)).toEqual(['Indices', 'Data Streams', 'Aliases', 'Templates', 'ILM', 'Snapshots', 'Create index']);
    expect(t[defaultIndex(t)]?.id).toBe('indices');
  });
  it('Monitor lists its screens and opens on Health check', () => {
    const t = groupTabs('monitor');
    expect(t.map((x) => x.label)).toEqual(['Health check', 'Performance', 'Search analysis', 'Relocating']);
    expect(t[defaultIndex(t)]?.id).toBe('health');
    expect(t.find((x) => x.label === 'Performance')?.id).toBe('ops');
  });
  it('Tools lists its screens and opens on Analysis', () => {
    const t = groupTabs('tools');
    expect(t.map((x) => x.label)).toEqual(['Analysis', 'Capacity planner', 'Force merge advisor', 'Cat']);
    expect(t[defaultIndex(t)]?.id).toBe('analysis');
  });
  it('keeps the bar order', () => {
    expect(buildNav(visibleTabs(true)).map((n) => (n.kind === 'tab' ? n.tab.id : n.id))).toEqual(['grid', 'nodes', 'data', 'monitor', 'tools', 'settings', 'console', 'events', 'diagnostics']);
  });
  it('registers the data streams screen', () => {
    expect(tabs.find((t) => t.id === 'datastreams')?.component).toBeDefined();
  });
});
