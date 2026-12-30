import { beforeEach, describe, expect, it, vi } from 'vitest';

const get = vi.fn();
vi.mock('./api', () => ({ api: { get: (...a: unknown[]) => get(...a) } }));

import { clearEntityCache, fetchEntities, SUGGEST_LIMIT } from './consoleentities';

function windowed(names: string[], matched = names.length) {
  return { rows: names.map((name) => ({ name, alias: name })), matched };
}

beforeEach(() => {
  get.mockReset();
  clearEntityCache();
});

describe('fetchEntities', () => {
  it('reads an index target from indices, data streams, and aliases, each once', async () => {
    get.mockImplementation(async (url: string) => {
      if (url.endsWith('/indices')) return windowed(['logs-1']);
      if (url.endsWith('/data-streams')) return windowed(['logs-ds']);
      return windowed(['logs-alias']);
    });
    const got = await fetchEntities('api/c/x', 'index', '', 'logs');
    expect(got.map((n) => `${n.what}:${n.name}`).sort()).toEqual(['alias:logs-alias', 'data stream:logs-ds', 'index:logs-1']);
    expect(get).toHaveBeenCalledTimes(3);
    await fetchEntities('api/c/x', 'index', '', 'logs');
    expect(get).toHaveBeenCalledTimes(3);
  });

  it('shares one request between identical lookups in flight', async () => {
    get.mockImplementation(async () => windowed(['p1', 'p2']));
    const [a, b] = await Promise.all([
      fetchEntities('api/c/x', 'policy', '', 'p'),
      fetchEntities('api/c/x', 'policy', '', 'p'),
    ]);
    expect(a).toEqual(b);
    expect(get).toHaveBeenCalledTimes(1);
  });

  it('answers a longer text from the complete answer of a shorter one', async () => {
    get.mockImplementation(async () => windowed(['hot-policy', 'warm-policy', 'cold']));
    await fetchEntities('api/c/x', 'policy', '', '');
    const narrowed = await fetchEntities('api/c/x', 'policy', '', 'war');
    expect(narrowed.map((n) => n.name)).toEqual(['warm-policy']);
    expect(get).toHaveBeenCalledTimes(1);
  });

  it('asks again when the shorter answer was cut by the limit', async () => {
    get.mockImplementation(async (_u: string, params: { q: string }) =>
      params.q === '' ? windowed(['a1', 'a2'], 500) : windowed(['a1x']),
    );
    await fetchEntities('api/c/x', 'policy', '', '');
    const narrowed = await fetchEntities('api/c/x', 'policy', '', 'a1');
    expect(narrowed.map((n) => n.name)).toEqual(['a1x']);
    expect(get).toHaveBeenCalledTimes(2);
  });

  it('asks the server for a bounded window with the typed text', async () => {
    get.mockImplementation(async () => windowed([]));
    await fetchEntities('api/c/x', 'template:index', '', 'tp');
    const [url, params] = get.mock.calls[0]!;
    expect(url).toBe('api/c/x/templates/composable');
    expect(params).toMatchObject({ q: 'tp', limit: SUGGEST_LIMIT });
  });

  it('lists snapshots of the repository typed before, and nothing without one', async () => {
    get.mockImplementation(async () => windowed(['snap-1']));
    expect(await fetchEntities('api/c/x', 'snapshot', '', '')).toEqual([]);
    expect(get).not.toHaveBeenCalled();
    const got = await fetchEntities('api/c/x', 'snapshot', 'my repo', '');
    expect(got.map((n) => n.name)).toEqual(['snap-1']);
    expect(get.mock.calls[0]![0]).toBe('api/c/x/repositories/my%20repo/snapshots');
  });

  it('answers an empty list when the lookup is refused, and remembers nothing wrong', async () => {
    get.mockRejectedValue(new Error('403'));
    expect(await fetchEntities('api/c/x', 'policy', '', 'x')).toEqual([]);
  });

  it('deduplicates alias names that point to several indices', async () => {
    get.mockImplementation(async () => ({ rows: [{ alias: 'a' }, { alias: 'a' }, { alias: 'b' }], matched: 3 }));
    const got = await fetchEntities('api/c/x', 'alias', '', '');
    expect(got.map((n) => n.name)).toEqual(['a', 'b']);
  });
});
