import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from './api';
import {
  NdjsonParser,
  asOpEvent,
  buildOpRequest,
  confirmPhrase,
  describeFilter,
  conflictDetail,
  describeOpError,
  failuresToText,
  isConfirmed,
  needsConfirm,
  opDef,
  parseMaxSegments,
  previewTarget,
  runOp,
  summarizeOutcome,
} from './ops';
import type { Selection } from './selection.svelte';

const names = (...n: string[]): Selection => ({ mode: 'names', names: new Set(n) });
const filterSel = (count: number): Selection => ({
  mode: 'filter',
  filter: { q: 'logs-*', health: 'red,yellow', status: null },
  count,
});

describe('buildOpRequest', () => {
  it('sends names for a names selection', () => {
    const req = buildOpRequest('refresh', names('a', 'b'));
    expect(req).toEqual({ action: 'refresh', target: { names: ['a', 'b'] }, params: {} });
  });

  it('sends the filter and the confirmed count for a filter selection', () => {
    const req = buildOpRequest('close', filterSel(48213));
    expect(req.target).toEqual({
      filter: { q: 'logs-*', health: 'red,yellow', status: null },
      expected_count: 48213,
    });
  });

  it('refuses an empty selection and more than 1000 names', () => {
    expect(() => buildOpRequest('open', names())).toThrow(/No indices/);
    const many = Array.from({ length: 1001 }, (_, i) => `i${i}`);
    expect(() => buildOpRequest('open', { mode: 'names', names: new Set(many) })).toThrow(/1000/);
    expect(() => buildOpRequest('open', filterSel(0))).toThrow(/empty/);
  });

  it('puts force merge parameters in params and nothing for other actions', () => {
    expect(buildOpRequest('forcemerge', names('a'), { max_num_segments: 1, only_expunge_deletes: true }).params).toEqual({
      max_num_segments: 1,
      only_expunge_deletes: true,
    });
    expect(buildOpRequest('forcemerge', names('a'), { only_expunge_deletes: false }).params).toEqual({});
    expect(buildOpRequest('flush', names('a'), { max_num_segments: 3 }).params).toEqual({});
    expect(() => buildOpRequest('forcemerge', names('a'), { max_num_segments: 0 })).toThrow(/at least 1/);
    expect(() => buildOpRequest('forcemerge', names('a'), { max_num_segments: 1.5 })).toThrow();
  });

  it('parses the max segments field', () => {
    expect(parseMaxSegments('')).toEqual({ ok: true, value: undefined });
    expect(parseMaxSegments(' 3 ')).toEqual({ ok: true, value: 3 });
    expect(parseMaxSegments('0').ok).toBe(false);
    expect(parseMaxSegments('-1').ok).toBe(false);
    expect(parseMaxSegments('1.5').ok).toBe(false);
    expect(parseMaxSegments('abc').ok).toBe(false);
  });
});

describe('confirm dialog gating', () => {
  it('confirms every destructive action, force merge and every filter selection', () => {
    for (const a of ['delete', 'close', 'forcemerge'] as const) expect(needsConfirm(a, names('x'))).toBe(true);
    for (const a of ['open', 'refresh', 'flush', 'clear_cache'] as const) {
      expect(needsConfirm(a, names('x'))).toBe(false);
      expect(needsConfirm(a, filterSel(5))).toBe(true);
    }
    expect(opDef('delete').destructive).toBe(true);
    expect(opDef('close').destructive).toBe(true);
    expect(opDef('refresh').destructive).toBe(false);
  });

  it('requires the word delete for named indices and the count for a filter', () => {
    expect(confirmPhrase('delete', names('a'))).toBe('delete');
    expect(confirmPhrase('delete', filterSel(48213))).toBe('48213');
    expect(confirmPhrase('close', names('a'))).toBeNull();
    expect(confirmPhrase('forcemerge', filterSel(3))).toBeNull();
  });

  it('enables the button only when the phrase is typed', () => {
    expect(isConfirmed(null, '')).toBe(true);
    expect(isConfirmed('delete', '')).toBe(false);
    expect(isConfirmed('delete', 'delet')).toBe(false);
    expect(isConfirmed('delete', 'deleted')).toBe(false);
    expect(isConfirmed('delete', 'delete')).toBe(true);
    expect(isConfirmed('delete', '  Delete ')).toBe(true);
    expect(isConfirmed('48213', '48213')).toBe(true);
    expect(isConfirmed('48213', '48,213')).toBe(true);
    expect(isConfirmed('48213', '4821')).toBe(false);
    expect(isConfirmed('48213', 'delete')).toBe(false);
  });

  it('previews the first names alphabetically and the filter in words', () => {
    const many = Array.from({ length: 25 }, (_, i) => `idx-${String(24 - i).padStart(2, '0')}`);
    const p = previewTarget({ mode: 'names', names: new Set(many) });
    expect(p.countText).toBe('25 indices');
    expect(p.names).toHaveLength(10);
    expect(p.names[0]).toBe('idx-00');
    expect(p.more).toBe(15);
    expect(p.filterText).toBeNull();
    expect(previewTarget(names('only')).countText).toBe('1 index');
    const f = previewTarget(filterSel(48213));
    expect(f.countText).toBe('48,213 indices');
    expect(f.names).toEqual([]);
    expect(f.filterText).toBe('name matches "logs-*", and health is red or yellow');
    expect(describeFilter({ q: null, health: null, status: null })).toBe('all indices (no filter)');
    expect(describeFilter({ q: 'abc', health: null, status: 'close' })).toBe('name contains "abc", and status is close');
  });
});

describe('NdjsonParser', () => {
  const prog = (done: number) => JSON.stringify({ type: 'progress', done, total: 10, failed: 0 });
  const result = JSON.stringify({ type: 'result', done: 9, failed: [{ index: 'a', status: 403, reason: 'no' }] });

  it('parses whole lines', () => {
    const p = new NdjsonParser();
    expect(p.push(`${prog(0)}\n${prog(5)}\n`)).toEqual([
      { type: 'progress', done: 0, total: 10, failed: 0 },
      { type: 'progress', done: 5, total: 10, failed: 0 },
    ]);
  });

  it('handles a line split at any byte position', () => {
    const text = `${prog(0)}\n${prog(5)}\n${result}\n`;
    for (let cut = 1; cut < text.length; cut++) {
      const p = new NdjsonParser();
      const events = [...p.push(text.slice(0, cut)), ...p.push(text.slice(cut)), ...p.end()];
      expect(events.map((e) => e.type)).toEqual(['progress', 'progress', 'result']);
    }
  });

  it('handles one character at a time', () => {
    const p = new NdjsonParser();
    const events = [];
    for (const ch of `${prog(1)}\n${result}`) events.push(...p.push(ch));
    expect(events).toHaveLength(1); // the result has no trailing newline yet
    events.push(...p.end());
    expect(events.map((e) => e.type)).toEqual(['progress', 'result']);
  });

  it('flushes a last line without newline at the end', () => {
    const p = new NdjsonParser();
    expect(p.push(result)).toEqual([]);
    expect(p.end()).toHaveLength(1);
    expect(p.end()).toEqual([]);
  });

  it('skips blank, malformed and unknown lines and counts them', () => {
    const p = new NdjsonParser();
    const events = p.push(`\n\r\n{not json\n${JSON.stringify({ type: 'other' })}\n${prog(2)}\n[1,2]\n`);
    expect(events).toHaveLength(1);
    expect(p.skipped).toBe(3);
  });

  it('copes with CRLF line ends and keeps only well-formed failures', () => {
    const p = new NdjsonParser();
    const line = JSON.stringify({ type: 'result', done: 1, failed: [{ index: 'x', status: 404, reason: 'gone' }, { bad: true }] });
    const events = p.push(`${line}\r\n`);
    expect(events).toEqual([{ type: 'result', done: 1, failed: [{ index: 'x', status: 404, reason: 'gone' }] }]);
    expect(asOpEvent({ type: 'progress', done: 'x' })).toBeUndefined();
  });
});

describe('runOp', () => {
  afterEach(() => vi.unstubAllGlobals());

  function stream(chunks: string[], opts: { abortAfter?: AbortController; fail?: boolean } = {}): Response {
    const enc = new TextEncoder();
    let i = 0;
    const body = new ReadableStream<Uint8Array>({
      pull(controller) {
        if (opts.fail && i === chunks.length) {
          controller.error(new TypeError('network error'));
          return;
        }
        if (i >= chunks.length) {
          controller.close();
          return;
        }
        controller.enqueue(enc.encode(chunks[i++]!));
      },
    });
    return new Response(body, { status: 200, headers: { 'content-type': 'application/x-ndjson' } });
  }

  const doc = {
    base: 'http://localhost/',
  };
  const req = buildOpRequest('refresh', names('a', 'b'));

  function mockFetch(res: Response | (() => Response)) {
    const fn = vi.fn(async () => (typeof res === 'function' ? res() : res));
    vi.stubGlobal('fetch', fn);
    vi.stubGlobal('document', { baseURI: doc.base });
    return fn;
  }

  it('streams progress and returns the result, with chunks cut in the middle of lines', async () => {
    const lines = [
      JSON.stringify({ type: 'progress', done: 0, total: 2, failed: 0 }),
      JSON.stringify({ type: 'progress', done: 1, total: 2, failed: 0 }),
      JSON.stringify({ type: 'result', done: 1, failed: [{ index: 'b', status: 403, reason: 'denied' }] }),
    ];
    const text = `${lines.join('\n')}\n`;
    const fetchFn = mockFetch(stream([text.slice(0, 20), text.slice(20, 95), text.slice(95)]));
    const seen: number[] = [];
    const out = await runOp('api/c/x', req, (p) => seen.push(p.done), new AbortController().signal);
    expect(seen).toEqual([0, 1]);
    expect(out).toEqual({ status: 'finished', done: 1, total: 2, failed: [{ index: 'b', status: 403, reason: 'denied' }] });
    const call = fetchFn.mock.calls[0] as unknown as [string, RequestInit];
    expect(call[0]).toBe('http://localhost/api/c/x/indices/ops');
    expect(call[1].method).toBe('POST');
    expect((call[1].headers as Record<string, string>)['X-Requested-With']).toBe('aperio');
    expect(JSON.parse(call[1].body as string)).toEqual(req);
  });

  it('throws ApiError for errors before the stream, and describes a 409 as a changed selection', async () => {
    mockFetch(
      new Response(JSON.stringify({ error: { kind: 'conflict', message: 'expected 5 indices, the filter now matches 7' } }), {
        status: 409,
      }),
    );
    const err = await runOp('api/c/x', req, () => {}, new AbortController().signal).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    const info = describeOpError(err);
    expect(info.kind).toBe('conflict');
    expect(info.detail).toContain('Review the selection');
    expect(info.detail).toContain('now matches 7');
  });

  it('does not repeat "nothing was changed" from the server text', () => {
    expect(conflictDetail('the filter matches 27554 indices now, not the expected 49998; nothing was changed')).toBe(
      'the filter matches 27554 indices now, not the expected 49998.',
    );
    expect(conflictDetail('Nothing was changed.')).toBe('The indices matching the filter are no longer the ones you confirmed.');
    const info = describeOpError(new ApiError('http', 409, 'expected 5, now 7; nothing was changed', undefined, { serverKind: 'conflict' }));
    expect(info.detail.match(/nothing was changed/gi)).toHaveLength(1);
  });

  it('reports a 403 with the privilege name', async () => {
    mockFetch(
      new Response(
        JSON.stringify({ error: { kind: 'forbidden', message: 'denied', es: { status: 403, type: 'security_exception', reason: 'denied', privilege: 'indices:admin/delete' } } }),
        { status: 403 },
      ),
    );
    const err = await runOp('api/c/x', req, () => {}, new AbortController().signal).catch((e: unknown) => e);
    const info = describeOpError(err);
    expect(info.kind).toBe('forbidden');
    expect(info.privilege).toBe('indices:admin/delete');
  });

  it('returns cancelled when aborted before the server answered', async () => {
    const ac = new AbortController();
    vi.stubGlobal('document', { baseURI: doc.base });
    vi.stubGlobal(
      'fetch',
      vi.fn((_url: string, init: RequestInit) => new Promise<Response>((_res, rej) => {
        init.signal?.addEventListener('abort', () => rej(new DOMException('aborted', 'AbortError')));
      })),
    );
    const p = runOp('api/c/x', req, () => {}, ac.signal);
    ac.abort();
    expect((await p).status).toBe('cancelled');
  });

  it('returns cancelled when aborted and interrupted when the stream breaks without a result', async () => {
    const ac = new AbortController();
    mockFetch(() => stream([`${JSON.stringify({ type: 'progress', done: 0, total: 2, failed: 0 })}\n`], { fail: true }));
    const broken = await runOp('api/c/x', req, () => {}, ac.signal);
    expect(broken).toEqual({ status: 'interrupted', progress: { done: 0, total: 2, failed: 0 } });

    const ac2 = new AbortController();
    const fetchFn = vi.fn(async (_url: string, init: RequestInit) => {
      const enc = new TextEncoder();
      const body = new ReadableStream<Uint8Array>({
        start(c) {
          c.enqueue(enc.encode(`${JSON.stringify({ type: 'progress', done: 0, total: 9, failed: 0 })}\n`));
          init.signal?.addEventListener('abort', () => c.error(new DOMException('aborted', 'AbortError')));
        },
      });
      return new Response(body, { status: 200 });
    });
    vi.stubGlobal('fetch', fetchFn);
    const p = runOp('api/c/x', req, (pr) => { if (pr.total === 9) ac2.abort(); }, ac2.signal);
    const out = await p;
    expect(out.status).toBe('cancelled');
  });
});

describe('result text', () => {
  it('summarizes outcomes and formats failures for the clipboard', () => {
    const def = opDef('close');
    expect(summarizeOutcome(def, { status: 'finished', done: 48, total: 50, failed: [{ index: 'a', status: 403, reason: 'x' }, { index: 'b', status: 404, reason: 'y' }] })).toBe(
      'Closed 48 of 50 indices; 2 failed.',
    );
    expect(summarizeOutcome(def, { status: 'finished', done: 1, total: 1, failed: [] })).toBe('Closed 1 of 1 index.');
    expect(summarizeOutcome(def, { status: 'cancelled', progress: { done: 3, total: 10, failed: 1 } })).toContain('Batches that already finished stay applied');
    expect(summarizeOutcome(def, { status: 'interrupted', progress: { done: 3, total: 10, failed: 1 } })).toContain('connection ended');
    expect(failuresToText([{ index: 'a', status: 403, reason: 'line1\nline2' }])).toBe('index\tstatus\treason\na\t403\tline1 line2');
  });
});
