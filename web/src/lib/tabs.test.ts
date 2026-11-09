import { describe, expect, it } from 'vitest';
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
