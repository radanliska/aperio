import { beforeEach, describe, expect, it, vi } from 'vitest';

const fetchMock = vi.fn();

import { createFieldProvider, describe as describeFields } from './consolefields';

const answer = (over: object = {}) => ({
  target: 'logs-*',
  indices_total: 2,
  max_indices: 50,
  fields: [{ name: 'a', kind: 'keyword' }],
  max_fields: 3000,
  truncated: false,
  refused: null,
  ...over,
});

function ok(body: object) {
  return new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } });
}

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
});

describe('the field provider', () => {
  it('asks once per target and shares the answer', async () => {
    fetchMock.mockImplementation(async () => ok(answer()));
    const provider = createFieldProvider('api/c/x');
    const [a, b] = await Promise.all([provider('logs-*'), provider('logs-*')]);
    await provider('logs-*');
    expect(a.fields).toEqual(b.fields);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(String(fetchMock.mock.calls[0]![0])).toContain('api/c/x/mapping-fields?index=logs-*');
  });

  it('turns a refusal of the account into a note and remembers it', async () => {
    fetchMock.mockImplementation(async () => new Response('{"error":{"kind":"forbidden","message":"denied"}}', { status: 403 }));
    const seen: string[] = [];
    const provider = createFieldProvider('api/c/x', (r) => seen.push(r.note));
    const r = await provider('secret');
    expect(r.forbidden).toBe(true);
    expect(r.fields).toEqual([]);
    expect(r.note).toContain('view_index_metadata');
    await provider('secret');
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(seen).toHaveLength(1);
  });

  it('says why a wide pattern gets no names', () => {
    expect(describeFields(answer({ refused: 'too_many_indices', indices_total: 312, fields: [] }))).toContain('312 indices');
    expect(describeFields(answer({ refused: 'width_unknown' }))).toContain('could not be checked');
    expect(describeFields(answer({ truncated: true }))).toContain('first 3000');
    expect(describeFields(answer())).toBe('');
  });
});
