import { describe, expect, it } from 'vitest';
import { SafeStorage, type StorageLike } from './storage';

function throwingBackend(): StorageLike {
  const fail = (): never => {
    throw new DOMException('blocked', 'SecurityError');
  };
  return { getItem: fail, setItem: fail, removeItem: fail };
}

describe('SafeStorage', () => {
  it('falls back to memory when the backend throws', () => {
    const s = new SafeStorage(() => throwingBackend());
    expect(s.get('a')).toBeNull();
    s.set('a', '1');
    expect(s.get('a')).toBe('1');
    s.remove('a');
    expect(s.get('a')).toBeNull();
  });

  it('works when storage is missing entirely', () => {
    const s = new SafeStorage(() => null);
    s.setJson('k', { x: 1 });
    expect(s.getJson('k', null)).toEqual({ x: 1 });
  });

  it('survives a getter that throws', () => {
    const s = new SafeStorage(() => {
      throw new Error('no access');
    });
    s.set('a', 'b');
    expect(s.get('a')).toBe('b');
  });

  it('uses the backend when available and returns fallback on bad JSON', () => {
    const data = new Map<string, string>();
    const backend: StorageLike = {
      getItem: (k) => data.get(k) ?? null,
      setItem: (k, v) => void data.set(k, v),
      removeItem: (k) => void data.delete(k),
    };
    const s = new SafeStorage(() => backend);
    s.set('a', 'not json');
    expect(data.get('a')).toBe('not json');
    expect(s.getJson('a', 42)).toBe(42);
  });
});
