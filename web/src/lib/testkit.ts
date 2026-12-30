/** Test helpers: a fake `fetch` router and stand-ins for `location` / `history` (the tests run in node). */
import { vi } from 'vitest';

export interface Call {
  method: string;
  url: string;
  path: string;
  body: unknown;
  headers: Record<string, string>;
}

export type Handler = (call: Call) => Response | undefined;

/** Installs a fake fetch. Handlers are tried in order; the first one that answers wins (else 404). */
export function stubApi(...handlers: Handler[]): { calls: Call[] } {
  const calls: Call[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const u = new URL(url);
      const call: Call = {
        method: init?.method ?? 'GET',
        url,
        path: u.pathname.replace(/^\//, ''),
        body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined,
        headers: (init?.headers ?? {}) as Record<string, string>,
      };
      calls.push(call);
      for (const h of handlers) {
        const r = h(call);
        if (r) return r;
      }
      return new Response(JSON.stringify({ error: { kind: 'not_found', message: 'not found' } }), { status: 404 });
    }),
  );
  return { calls };
}

export const json = (body: unknown, status = 200, headers?: Record<string, string>): Response =>
  new Response(JSON.stringify(body), { status, headers });

export const errorBody = (kind: string, message: string, status: number, headers?: Record<string, string>): Response =>
  json({ error: { kind, message } }, status, headers);

/** `location.hash` and `history.replaceState` for the hash router. */
export function stubLocation(hash = ''): { hash: () => string; assigned: string[] } {
  const assigned: string[] = [];
  const loc = {
    hash,
    /** `location.assign(url)`: a full navigation, recorded instead of performed. */
    assign: (url: string) => {
      assigned.push(url);
    },
  };
  vi.stubGlobal('location', loc);
  vi.stubGlobal('history', {
    replaceState: (_s: unknown, _t: string, h: string) => {
      loc.hash = h;
    },
  });
  return { hash: () => loc.hash, assigned };
}
