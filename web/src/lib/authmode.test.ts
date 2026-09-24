import { describe, expect, it } from 'vitest';
import { accountCheckApplies, accountCheckForRequest, authBadge, effectiveAuthChoice } from './authmode';

describe('effectiveAuthChoice (Connect form default)', () => {
  it('defaults to login when the server has an application login, else basic', () => {
    expect(effectiveAuthChoice(null, true)).toBe('login');
    expect(effectiveAuthChoice(null, false)).toBe('basic');
  });
  it('keeps an explicit pick', () => {
    expect(effectiveAuthChoice('none', true)).toBe('none');
    expect(effectiveAuthChoice('basic', true)).toBe('basic');
    expect(effectiveAuthChoice('none', false)).toBe('none');
  });
  it('never sends login without an application login', () => {
    expect(effectiveAuthChoice('login', false)).toBe('basic');
    expect(effectiveAuthChoice('login', true)).toBe('login');
  });
});

describe('authBadge', () => {
  it('has short text for every mode, not only a color', () => {
    expect(authBadge('login').text).toBe('login');
    expect(authBadge('basic').text).toBe('account');
    expect(authBadge('none').text).toBe('no auth');
    for (const m of ['login', 'basic', 'none'] as const) expect(authBadge(m).title.length).toBeGreaterThan(5);
  });
});

describe('account check of the Connect form', () => {
  it('applies to mode basic only', () => {
    expect(accountCheckApplies('basic')).toBe(true);
    expect(accountCheckApplies('login')).toBe(false);
    expect(accountCheckApplies('none')).toBe(false);
  });
  it('is sent only when root and applicable', () => {
    expect(accountCheckForRequest('basic', 'root')).toBe('root');
    expect(accountCheckForRequest('basic', 'authenticate')).toBeUndefined();
    expect(accountCheckForRequest('none', 'root')).toBeUndefined();
    expect(accountCheckForRequest('login', 'root')).toBeUndefined();
  });
});
