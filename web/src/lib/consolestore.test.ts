import { describe, expect, it } from 'vitest';
import { SafeStorage, type StorageLike } from './storage';
import {
  addSaved,
  HISTORY_BODY_BUDGET,
  HISTORY_LIMIT,
  KEY_DRAFT,
  KEY_HISTORY,
  KEY_SAVED,
  loadDraft,
  loadHistory,
  loadSaved,
  MAX_NAME_LENGTH,
  MAX_STORED_BODY,
  pushHistory,
  removeHistory,
  removeSaved,
  saveDraft,
  saveHistory,
  saveSaved,
  type HistoryEntry,
} from './consolestore';

function memoryBackend(): StorageLike & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (k) => data.get(k) ?? null,
    setItem: (k, v) => void data.set(k, v),
    removeItem: (k) => void data.delete(k),
  };
}

const get = (path: string, body = '') => ({ method: 'GET' as const, path, body });

describe('history', () => {
  it('puts the newest first and remembers the status', () => {
    let list: HistoryEntry[] = [];
    list = pushHistory(list, get('/a'), 1000, 200);
    list = pushHistory(list, get('/b'), 2000, 404);
    expect(list.map((e) => e.path)).toEqual(['/b', '/a']);
    expect(list.map((e) => e.status)).toEqual([404, 200]);
    expect(list[0]!.at).toBe(2000);
  });
  it('moves an identical request to the top instead of repeating it', () => {
    let list: HistoryEntry[] = [];
    list = pushHistory(list, get('/a', '{}'), 1);
    list = pushHistory(list, get('/b'), 2);
    list = pushHistory(list, get('/a', '{}'), 3);
    expect(list.map((e) => e.path)).toEqual(['/a', '/b']);
    // The same path with another body is another request.
    list = pushHistory(list, get('/a', '{"x":1}'), 4);
    expect(list.map((e) => [e.path, e.body])).toEqual([['/a', '{"x":1}'], ['/a', '{}'], ['/b', '']]);
  });
  it('keeps at most 50 entries', () => {
    let list: HistoryEntry[] = [];
    for (let i = 0; i < 80; i++) list = pushHistory(list, get(`/p${i}`), i);
    expect(list).toHaveLength(HISTORY_LIMIT);
    expect(list[0]!.path).toBe('/p79');
    expect(list[HISTORY_LIMIT - 1]!.path).toBe('/p30');
  });
  it('does not store a body over 100 KB', () => {
    const big = 'x'.repeat(MAX_STORED_BODY + 1);
    const list = pushHistory([], { method: 'POST', path: '/_bulk', body: big }, 1);
    expect(list[0]!.body).toBe('');
    expect(list[0]!.bodyOmitted).toBe(true);
    const at = 'x'.repeat(MAX_STORED_BODY);
    expect(pushHistory([], { method: 'POST', path: '/x', body: at }, 1)[0]!.body).toHaveLength(MAX_STORED_BODY);
  });
  it('keeps the bodies of the history within the budget, dropping the oldest first', () => {
    let list: HistoryEntry[] = [];
    const body = 'y'.repeat(MAX_STORED_BODY);
    for (let i = 0; i < 30; i++) list = pushHistory(list, { method: 'POST', path: `/p${i}`, body }, i);
    const total = list.reduce((n, e) => n + e.body.length, 0);
    expect(total).toBeLessThanOrEqual(HISTORY_BODY_BUDGET);
    expect(list[0]!.body).toHaveLength(MAX_STORED_BODY);
    expect(list[list.length - 1]!.bodyOmitted).toBe(true);
  });
  it('removes one entry', () => {
    let list: HistoryEntry[] = [];
    list = pushHistory(list, get('/a'), 1);
    list = pushHistory(list, get('/b'), 2);
    const next = removeHistory(list, list[0]!.id);
    expect(next.map((e) => e.path)).toEqual(['/a']);
    expect(removeHistory(next, 'no-such-id')).toEqual(next);
  });
});

describe('saved requests', () => {
  it('adds, replaces by name, and removes', () => {
    let list = addSaved([], '  Health  ', get('/_cluster/health'), 1)!;
    expect(list.map((e) => e.name)).toEqual(['Health']);
    list = addSaved(list, 'Nodes', get('/_cat/nodes'), 2)!;
    expect(list.map((e) => e.name)).toEqual(['Nodes', 'Health']);
    list = addSaved(list, 'Health', get('/_cluster/health?pretty'), 3)!;
    expect(list.map((e) => [e.name, e.path])).toEqual([['Health', '/_cluster/health?pretty'], ['Nodes', '/_cat/nodes']]);
    expect(removeSaved(list, list[0]!.id).map((e) => e.name)).toEqual(['Nodes']);
  });
  it('refuses a blank name and cuts a long one', () => {
    expect(addSaved([], '   ', get('/x'), 1)).toBeNull();
    expect(addSaved([], 'n'.repeat(500), get('/x'), 1)![0]!.name).toHaveLength(MAX_NAME_LENGTH);
  });
});

describe('persistence through the safe storage', () => {
  it('round-trips the history, the saved requests, and the draft', () => {
    const backend = memoryBackend();
    const store = new SafeStorage(() => backend);
    saveHistory(store, pushHistory([], get('/a'), 1, 200));
    saveSaved(store, addSaved([], 'A', get('/a'), 1)!);
    saveDraft(store, { method: 'PUT', path: '/idx', body: '{}' });
    // A new wrapper over the same backend is the page after a reload.
    const again = new SafeStorage(() => backend);
    expect(loadHistory(again).map((e) => e.path)).toEqual(['/a']);
    expect(loadSaved(again).map((e) => e.name)).toEqual(['A']);
    expect(loadDraft(again)).toEqual({ method: 'PUT', path: '/idx', body: '{}' });
  });
  it('does not keep a draft body over 100 KB', () => {
    const store = new SafeStorage(() => memoryBackend());
    saveDraft(store, { method: 'POST', path: '/x', body: 'x'.repeat(MAX_STORED_BODY + 1) });
    expect(loadDraft(store)).toEqual({ method: 'POST', path: '/x', body: '' });
  });
  it('ignores damaged data', () => {
    const backend = memoryBackend();
    const store = new SafeStorage(() => backend);
    backend.data.set(KEY_HISTORY, '{not json');
    backend.data.set(KEY_SAVED, JSON.stringify([{ id: 1 }, 'x', null, { id: 'a', name: '', method: 'GET', path: '/', body: '' }]));
    backend.data.set(KEY_DRAFT, JSON.stringify({ method: 'PATCH', path: '/', body: '' }));
    expect(loadHistory(store)).toEqual([]);
    expect(loadSaved(store)).toEqual([]);
    expect(loadDraft(store)).toBeNull();
    backend.data.set(
      KEY_HISTORY,
      JSON.stringify([{ id: 'a', at: 1, method: 'GET', path: '/ok', body: '' }, { id: 'b', method: 'GET', path: '/no-time', body: '' }, { method: 'TRACE' }]),
    );
    expect(loadHistory(store).map((e) => e.path)).toEqual(['/ok']);
  });
  it('works when the storage is unavailable: nothing is remembered, nothing throws', () => {
    const broken: StorageLike = {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('blocked');
      },
      removeItem: () => {
        throw new Error('blocked');
      },
    };
    const store = new SafeStorage(() => broken);
    expect(() => saveHistory(store, pushHistory([], get('/a'), 1))).not.toThrow();
    // The wrapper keeps an in-memory copy for the life of the page.
    expect(loadHistory(store).map((e) => e.path)).toEqual(['/a']);
    const none = new SafeStorage(() => null);
    expect(loadSaved(none)).toEqual([]);
    expect(loadDraft(none)).toBeNull();
  });
});
