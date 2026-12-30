import { parseOidcErrorCode } from './oidcErrors';

/** Pure hash-route parsing. `#/login`, `#/connect`, `#/diagnostics`, `#/c/<cluster>/<tab>`. */

export type Route =
  | { name: 'login'; next: string | undefined; error?: string }
  | { name: 'connect' }
  | { name: 'diagnostics' }
  | { name: 'cluster'; cluster: string; tab: string; arg?: string; sub?: string; q?: string }
  | { name: 'notfound'; hash: string };

/** A `next` target is only ever an in-app hash route, never the login page itself. */
export function safeNext(next: string | null | undefined): string | undefined {
  if (!next || !next.startsWith('#/') || next.startsWith('#/login')) return undefined;
  return next;
}

export function parseHash(hash: string): Route {
  const raw = hash.startsWith('#') ? hash.slice(1) : hash;
  const [pathPart = '', queryPart = ''] = splitOnce(raw, '?');
  const segments = pathPart.split('/').filter((s) => s.length > 0);
  const head = segments[0];
  if (head === undefined || head === 'connect') {
    return segments.length <= 1 ? { name: 'connect' } : { name: 'notfound', hash };
  }
  if (head === 'diagnostics') {
    return segments.length === 1 ? { name: 'diagnostics' } : { name: 'notfound', hash };
  }
  if (head === 'login') {
    // `?error=<code>` is the reason a single sign-on attempt came back (the server redirects there).
    const params = new URLSearchParams(queryPart);
    const route: Route = { name: 'login', next: safeNext(params.get('next')) };
    const error = parseOidcErrorCode(params.get('error'));
    if (error) route.error = error;
    return route;
  }
  if (head === 'c' && segments.length >= 2 && segments.length <= 5) {
    try {
      // `#/c/<cluster>/<tab>/<arg>[/<sub>]`: detail views (`index/<name>`, `node/<name>`) carry the name
      // in `arg` and may name one of their sections in `sub` (`node/<name>/shards`).
      const route: Route = {
        name: 'cluster',
        cluster: decodeURIComponent(segments[1] ?? ''),
        tab: decodeURIComponent(segments[2] ?? ''),
      };
      if (segments.length >= 4) route.arg = decodeURIComponent(segments[3] ?? '');
      if (segments.length === 5) route.sub = decodeURIComponent(segments[4] ?? '');
      // `?q=<text>` prefills the filter of a list (`#/c/<cluster>/datastreams?q=logs-app-*`).
      const q = new URLSearchParams(queryPart).get('q');
      if (q) route.q = q;
      return route;
    } catch {
      return { name: 'notfound', hash };
    }
  }
  return { name: 'notfound', hash };
}

export function clusterHash(cluster: string, tab?: string, arg?: string, sub?: string, q?: string): string {
  const hash = clusterPath(cluster, tab, arg, sub);
  return q ? `${hash}?q=${encodeURIComponent(q)}` : hash;
}

function clusterPath(cluster: string, tab?: string, arg?: string, sub?: string): string {
  const base = `#/c/${encodeURIComponent(cluster)}`;
  if (!tab) return base;
  const withTab = `${base}/${encodeURIComponent(tab)}`;
  if (arg === undefined) return withTab;
  const withArg = `${withTab}/${encodeURIComponent(arg)}`;
  return sub === undefined ? withArg : `${withArg}/${encodeURIComponent(sub)}`;
}

export const DIAGNOSTICS_HASH = '#/diagnostics';

export function loginHash(next?: string): string {
  const safe = safeNext(next);
  return safe ? `#/login?next=${encodeURIComponent(safe)}` : '#/login';
}

function splitOnce(s: string, sep: string): [string, string] {
  const i = s.indexOf(sep);
  return i < 0 ? [s, ''] : [s.slice(0, i), s.slice(i + 1)];
}
