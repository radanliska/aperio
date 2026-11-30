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

describe('Data inspect group', () => {
  const group = buildNav(visibleTabs(false)).find((n) => n.kind === 'group' && n.id === 'inspect');
  it('lists its screens alphabetically', () => {
    expect(group?.kind === 'group' && group.tabs.map((t) => t.label)).toEqual(['Analysis', 'Capacity planner', 'Cat', 'Data Streams', 'Force merge advisor', 'Health check', 'Indices', 'Search analysis', 'Tasks and thread pools']);
  });
  it('opens on Indices', () => {
    expect(group?.kind === 'group' && group.tabs[defaultIndex(group.tabs)]?.id).toBe('indices');
  });
  it('registers the data streams screen', () => {
    expect(tabs.find((t) => t.id === 'datastreams')?.component).toBeDefined();
  });
});
