import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import ProgressBar from '../components/ProgressBar.svelte';
import { LineSplitter, requestWithProgress, setRequestObserver, type WorkUpdate } from './api';
import { keepForward, percentOf, progressText } from './workprogress.svelte';
import { percentToAngle } from './progressmark';

const upd = (over: Partial<WorkUpdate>): WorkUpdate => ({ phase: 'Reading segments', done: 0, total: 10, detail: '', ...over });

function ndjson(lines: unknown[], chunk = 7): Response {
  const bytes = new TextEncoder().encode(lines.map((l) => JSON.stringify(l)).join('\n') + '\n');
  const parts: Uint8Array[] = [];
  for (let i = 0; i < bytes.length; i += chunk) parts.push(bytes.slice(i, i + chunk));
  const body = new ReadableStream<Uint8Array>({
    start(c) {
      parts.forEach((p) => c.enqueue(p));
      c.close();
    },
  });
  return new Response(body, { status: 200, headers: { 'content-type': 'application/x-ndjson' } });
}

afterEach(() => vi.unstubAllGlobals());

describe('percentOf', () => {
  it('is done over total, clamped to 0..100', () => {
    expect(percentOf(upd({ done: 3, total: 12 }))).toBe(25);
    expect(percentOf(upd({ done: 99, total: 12 }))).toBe(100);
    expect(percentOf(upd({ done: 0, total: 0 }))).toBe(100);
  });
  it('is null for an indeterminate phase and when there is no report', () => {
    expect(percentOf(upd({ total: null, done: 5 }))).toBeNull();
    expect(percentOf(null)).toBeNull();
  });
  it('writes the phase with its units', () => {
    expect(progressText(upd({ detail: '37 of 120 chunks' }), 'x')).toBe('Reading segments: 37 of 120 chunks');
    expect(progressText(upd({}), 'x')).toBe('Reading segments');
    expect(progressText(null, 'Working')).toBe('Working');
  });
});

describe('keepForward', () => {
  it('does not go back inside a phase, but follows a new phase or a new total', () => {
    const a = upd({ done: 16, total: 26 });
    expect(keepForward(a, upd({ done: 14, total: 26 }))).toBe(a);
    const b = upd({ done: 17, total: 26 });
    expect(keepForward(a, b)).toBe(b);
    const other = upd({ phase: 'Ranking', done: 0, total: null });
    expect(keepForward(a, other)).toBe(other);
    const bigger = upd({ done: 1, total: 40 });
    expect(keepForward(a, bigger)).toBe(bigger);
    expect(keepForward(null, b)).toBe(b);
  });
});

describe('LineSplitter', () => {
  it('returns complete lines only and keeps the rest for the next chunk', () => {
    const s = new LineSplitter();
    expect(s.push('{"a":1}\n{"b"')).toEqual(['{"a":1}']);
    expect(s.push(':2}\n\n')).toEqual(['{"b":2}']);
    expect(s.push('{"c":3}')).toEqual([]);
    expect(s.end()).toEqual(['{"c":3}']);
  });
});

describe('requestWithProgress', () => {
  it('reports growing progress, then returns the result', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () =>
        ndjson([
          { type: 'progress', phase: 'Reading segments', done: 0, total: 4, detail: '0 of 2 chunks' },
          { type: 'progress', phase: 'Reading segments', done: 3, total: 4, detail: '1 of 2 chunks' },
          { type: 'progress', phase: 'Reading segments', done: 4, total: 4, detail: '2 of 2 chunks' },
          { type: 'result', result: { rows: [1, 2] } },
        ]),
      ),
    );
    const seen: WorkUpdate[] = [];
    const r = await requestWithProgress<{ rows: number[] }>('api/c/x/forcemerge/advice', { base: 'http://h/', onProgress: (u) => seen.push(u) });
    expect(r).toEqual({ rows: [1, 2] });
    expect(seen.map((u) => u.done)).toEqual([0, 3, 4]);
    const calls = (fetch as unknown as ReturnType<typeof vi.fn>).mock.calls as [string, RequestInit][];
    expect((calls[0]?.[1].headers as Record<string, string>)['Accept']).toBe('application/x-ndjson');
  });

  it('keeps an indeterminate phase without a total', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ndjson([{ type: 'progress', phase: 'Reading the index list', done: 0, total: null, detail: '' }, { type: 'result', result: 1 }])));
    const seen: WorkUpdate[] = [];
    await requestWithProgress('api/c/x/y', { base: 'http://h/', onProgress: (u) => seen.push(u) });
    expect(seen[0]?.total).toBeNull();
  });

  it('turns an error line into the ApiError a plain request would throw', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => ndjson([{ type: 'error', status: 403, error: { kind: 'forbidden', message: 'denied', es: { status: 403, type: 'security_exception', reason: 'denied', privilege: 'monitor' } } }])),
    );
    await expect(requestWithProgress('api/c/x/y', { base: 'http://h/' })).rejects.toMatchObject({ kind: 'forbidden', status: 403, message: 'denied' });
  });

  it('tells the request observer about an error that arrives inside the stream', async () => {
    const events: { path: string; error?: unknown }[] = [];
    setRequestObserver((e) => events.push({ path: e.path, error: e.error }));
    vi.stubGlobal('fetch', vi.fn(async () => ndjson([{ type: 'error', status: 403, error: { kind: 'forbidden', message: 'denied' } }])));
    await requestWithProgress('api/c/x/healthcheck', { base: 'http://h/' }).catch(() => undefined);
    setRequestObserver(undefined);
    expect(events.some((e) => e.path === 'api/c/x/healthcheck' && e.error !== undefined)).toBe(true);
  });

  it('accepts a plain JSON answer (cached result or an older server)', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{"ok":true}', { status: 200, headers: { 'content-type': 'application/json' } })));
    const seen: WorkUpdate[] = [];
    expect(await requestWithProgress('api/c/x/y', { base: 'http://h/', onProgress: (u) => seen.push(u) })).toEqual({ ok: true });
    expect(seen).toEqual([]);
  });

  it('fails when the stream ends without a result', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ndjson([{ type: 'progress', phase: 'p', done: 0, total: 1, detail: '' }])));
    await expect(requestWithProgress('api/c/x/y', { base: 'http://h/' })).rejects.toMatchObject({ kind: 'http' });
  });

  it('ignores a malformed line and clamps done to total', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('not json\n{"type":"progress","phase":"p","done":50,"total":5}\n{"type":"result","result":2}\n', { status: 200, headers: { 'content-type': 'application/x-ndjson' } })));
    const seen: WorkUpdate[] = [];
    expect(await requestWithProgress('api/c/x/y', { base: 'http://h/', onProgress: (u) => seen.push(u) })).toBe(2);
    expect(seen[0]?.done).toBe(5);
  });

  it('stops with an AbortError when aborted', async () => {
    const ctl = new AbortController();
    vi.stubGlobal(
      'fetch',
      vi.fn(async (_u: string, init: RequestInit) => {
        const body = new ReadableStream<Uint8Array>({
          start(c) {
            init.signal?.addEventListener('abort', () => c.error(new DOMException('aborted', 'AbortError')));
          },
        });
        return new Response(body, { status: 200, headers: { 'content-type': 'application/x-ndjson' } });
      }),
    );
    const p = requestWithProgress('api/c/x/y', { base: 'http://h/', signal: ctl.signal });
    setTimeout(() => ctl.abort(), 5);
    await expect(p).rejects.toMatchObject({ name: 'AbortError' });
  });
});

describe('ProgressBar', () => {
  const html = (props: Record<string, unknown>) => render(ProgressBar, { props: { value: null, label: 'Progress of the test', ...props } }).body;

  it('is a determinate progressbar with a value, a percent and an accessible name', () => {
    const out = html({ value: 31, text: 'Reading segments: 37 of 120 chunks' });
    expect(out).toContain('role="progressbar"');
    expect(out).toContain('aria-valuenow="31"');
    expect(out).toContain('aria-valuemin="0"');
    expect(out).toContain('aria-valuemax="100"');
    expect(out).toContain('aria-label="Progress of the test"');
    expect(out).toMatch(/width:\s*31%/);
    expect(out).toContain('Reading segments: 37 of 120 chunks');
    expect(out).toContain('31%');
  });

  it('is indeterminate without a value and shows elapsed seconds, never a percent', () => {
    const out = html({ value: null, indeterminate: true, text: 'Reading the index list', elapsedSec: 12 });
    expect(out).toContain('role="progressbar"');
    expect(out).not.toContain('aria-valuenow');
    expect(out).toContain('12 s');
    expect(out).not.toContain('%');
    expect(out).toMatch(/class="bar [^"]*indeterminate/);
  });

  it('draws the mark ring with the sweep angle of the real percent, aria-hidden, text beside it', () => {
    const out = html({ value: 25, variant: 'mark', text: 'Reading shards', detail: '3 of 12 chunks' });
    expect(out).toContain('role="progressbar"');
    expect(out).toContain('aria-valuenow="25"');
    expect(out).toContain('data-sweep="90"');
    expect(out).toMatch(/--p:\s*90/);
    expect(out).toMatch(/aria-hidden="true"[^>]*data-testid="progress-mark"|data-testid="progress-mark"[^>]*aria-hidden="true"/);
    expect(out).toContain('Reading shards');
    expect(out).toContain('3 of 12 chunks');
  });

  it('the indeterminate mark pulses, has no sweep angle and no value, and shows seconds', () => {
    const out = html({ value: null, indeterminate: true, variant: 'mark-lg', text: 'Reading the index list', elapsedSec: 7 });
    expect(out).not.toContain('aria-valuenow');
    expect(out).not.toContain('data-sweep');
    expect(out).toMatch(/class="mark[^"]*pulse/);
    expect(out).toContain('7 s');
  });
});

describe('percentToAngle', () => {
  it('maps 0..100 percent to 0..360 degrees clockwise', () => {
    expect(percentToAngle(0)).toBe(0);
    expect(percentToAngle(25)).toBe(90);
    expect(percentToAngle(50)).toBe(180);
    expect(percentToAngle(100)).toBe(360);
    expect(percentToAngle(31)).toBe(111.6);
  });
  it('clamps and treats unknown as no sweep', () => {
    expect(percentToAngle(-5)).toBe(0);
    expect(percentToAngle(140)).toBe(360);
    expect(percentToAngle(null)).toBe(0);
    expect(percentToAngle(Number.NaN)).toBe(0);
  });
  it('grows with the percent', () => {
    let last = -1;
    for (let p = 0; p <= 100; p += 3) {
      const a = percentToAngle(p);
      expect(a).toBeGreaterThanOrEqual(last);
      last = a;
    }
  });
});
