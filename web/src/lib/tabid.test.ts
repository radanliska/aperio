import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  TAB_CLUSTER_KEY,
  TAB_ID_KEY,
  getTabCluster,
  getTabId,
  isNewborn,
  isValidTabId,
  newTabId,
  replaceTabId,
  resetTabIdForTests,
  setTabCluster,
  shouldTryInherit,
  signInNote,
} from './tabid';

function fakeSession(initial: Record<string, string> = {}): Record<string, string> {
  const data = { ...initial };
  vi.stubGlobal('sessionStorage', {
    getItem: (k: string) => data[k] ?? null,
    setItem: (k: string, v: string) => {
      data[k] = v;
    },
    removeItem: (k: string) => {
      delete data[k];
    },
  });
  return data;
}

beforeEach(() => resetTabIdForTests());
afterEach(() => vi.unstubAllGlobals());

describe('tab id generation and validation', () => {
  it('makes 32 characters of base64url that the server accepts', () => {
    for (let i = 0; i < 50; i++) {
      const id = newTabId();
      expect(id).toHaveLength(32);
      expect(isValidTabId(id)).toBe(true);
    }
    expect(newTabId()).not.toBe(newTabId());
  });

  it('validates 16 to 64 characters of [A-Za-z0-9_-]', () => {
    expect(isValidTabId('a'.repeat(15))).toBe(false);
    expect(isValidTabId('a'.repeat(16))).toBe(true);
    expect(isValidTabId('a-_Z9'.repeat(12) + 'abcd')).toBe(true); // 64
    expect(isValidTabId('a'.repeat(65))).toBe(false);
    expect(isValidTabId('a'.repeat(15) + '+')).toBe(false);
    expect(isValidTabId('a'.repeat(15) + '=')).toBe(false);
    expect(isValidTabId(undefined)).toBe(false);
    expect(isValidTabId(42)).toBe(false);
  });
});

describe('storage', () => {
  it('creates the id once, stores it, and a reload (existing id) is not newborn', () => {
    const data = fakeSession();
    const id = getTabId();
    expect(data[TAB_ID_KEY]).toBe(id);
    expect(getTabId()).toBe(id);
    expect(isNewborn()).toBe(true);
    resetTabIdForTests(); // a new page load in the same tab
    expect(getTabId()).toBe(id);
    expect(isNewborn()).toBe(false);
  });

  it('replaces an invalid stored id', () => {
    fakeSession({ [TAB_ID_KEY]: 'short' });
    expect(isValidTabId(getTabId())).toBe(true);
    expect(getTabId()).not.toBe('short');
  });

  it('a duplicate replaces the id, becomes newborn and forgets the cluster of the origin', () => {
    const data = fakeSession();
    const first = getTabId();
    setTabCluster('prod');
    resetTabIdForTests();
    expect(getTabId()).toBe(first);
    expect(isNewborn()).toBe(false);
    expect(getTabCluster()).toBe('prod');
    const next = replaceTabId();
    expect(next).not.toBe(first);
    expect(data[TAB_ID_KEY]).toBe(next);
    expect(isNewborn()).toBe(true);
    expect(getTabCluster()).toBeNull();
    expect(TAB_CLUSTER_KEY in data).toBe(false);
  });

  it('remembers the cluster in sessionStorage and clears it', () => {
    const data = fakeSession();
    setTabCluster('prod');
    expect(data[TAB_CLUSTER_KEY]).toBe('prod');
    setTabCluster(null);
    expect(getTabCluster()).toBeNull();
  });

  it('works from memory when sessionStorage is missing or throws', () => {
    // missing (node): the default
    const a = getTabId();
    expect(getTabId()).toBe(a);
    setTabCluster('x');
    expect(getTabCluster()).toBe('x');
    // throwing
    resetTabIdForTests();
    vi.stubGlobal('sessionStorage', {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('blocked');
      },
      removeItem: () => {
        throw new Error('blocked');
      },
    });
    const b = getTabId();
    expect(isValidTabId(b)).toBe(true);
    expect(getTabId()).toBe(b);
    setTabCluster('y');
    expect(getTabCluster()).toBe('y');
    setTabCluster(null);
    expect(getTabCluster()).toBeNull();
  });
});

describe('sign-in note and inheritance rule', () => {
  const names: Record<string, string> = { b: 'Cluster B' };
  const nameOf = (id: string) => names[id];

  it('shows the note only when this tab is signed in to a different cluster', () => {
    expect(signInNote('a', 'b', nameOf)).toBe(
      'In this tab you are signed in to Cluster B. Signing in here signs you out of it in this tab.',
    );
    expect(signInNote('a', 'zzz', nameOf)).toContain('signed in to zzz.');
    expect(signInNote('a', 'a', nameOf)).toBeNull();
    expect(signInNote('a', null, nameOf)).toBeNull();
  });

  it('attempts inheritance only for a newborn tab, once, in mode basic', () => {
    expect(shouldTryInherit({ newborn: true, tried: false, mode: 'basic' })).toBe(true);
    expect(shouldTryInherit({ newborn: false, tried: false, mode: 'basic' })).toBe(false);
    expect(shouldTryInherit({ newborn: true, tried: true, mode: 'basic' })).toBe(false);
    expect(shouldTryInherit({ newborn: true, tried: false, mode: 'none' })).toBe(false);
    expect(shouldTryInherit({ newborn: true, tried: false, mode: 'login' })).toBe(false);
    expect(shouldTryInherit({ newborn: true, tried: false, mode: undefined })).toBe(false);
  });
});
