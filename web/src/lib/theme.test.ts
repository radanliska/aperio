import { describe, expect, it } from 'vitest';
import { effectiveChoice, parseTheme, resolveTheme } from './theme';

describe('parseTheme', () => {
  it('accepts the three choices only', () => {
    expect(parseTheme('system')).toBe('system');
    expect(parseTheme('light')).toBe('light');
    expect(parseTheme('dark')).toBe('dark');
    expect(parseTheme('blue')).toBeNull();
    expect(parseTheme(null)).toBeNull();
    expect(parseTheme(undefined)).toBeNull();
  });
});

describe('effectiveChoice', () => {
  it('prefers the user over the server default', () => {
    expect(effectiveChoice('light', 'dark')).toBe('light');
    expect(effectiveChoice(null, 'dark')).toBe('dark');
  });
});

describe('resolveTheme', () => {
  it('follows the OS for system and ignores it otherwise', () => {
    expect(resolveTheme('system', true)).toBe('dark');
    expect(resolveTheme('system', false)).toBe('light');
    expect(resolveTheme('light', true)).toBe('light');
    expect(resolveTheme('dark', false)).toBe('dark');
  });
});
