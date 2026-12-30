/**
 * Names for the console's path completion: indices, aliases, data streams, templates, policies,
 * repositories, and snapshots, read through the endpoints the app already has (`indices`,
 * `aliases`, `data-streams`, `templates/{kind}`, `ilm/policies`, `repositories`, and
 * `repositories/{repo}/snapshots`), each with its server-side `q` filter and a small `limit`.
 *
 * No request per keystroke: the caller debounces, an answer is kept 30 seconds, an answer that
 * held every match of a shorter text answers the longer text locally, identical requests in
 * flight are shared, and the cache holds at most 120 entries.
 */
import { api } from './api';
import type { EntityKind } from './consolepath';

export interface EntityName {
  name: string;
  /** What it is, for the list (`index`, `alias`, `data stream`, ...). */
  what: string;
}

interface CacheEntry {
  at: number;
  names: EntityName[];
  /** The answer held every match (no limit was hit). */
  complete: boolean;
}

const TTL_MS = 30_000;
const MAX_ENTRIES = 120;
export const SUGGEST_LIMIT = 30;

const cache = new Map<string, CacheEntry>();
const inflight = new Map<string, Promise<CacheEntry>>();

/** Forgets everything (the cluster changed, or a test). */
export function clearEntityCache(): void {
  cache.clear();
  inflight.clear();
}

function keyOf(apiBase: string, kind: EntityKind, scope: string, prefix: string): string {
  return `${apiBase}\u0000${kind}\u0000${scope}\u0000${prefix}`;
}

function fromCache(apiBase: string, kind: EntityKind, scope: string, prefix: string, now: number): EntityName[] | null {
  const lower = prefix.toLowerCase();
  for (let n = lower.length; n >= 0; n--) {
    const hit = cache.get(keyOf(apiBase, kind, scope, lower.slice(0, n)));
    if (!hit || now - hit.at > TTL_MS) continue;
    if (n === lower.length) return hit.names;
    if (hit.complete) return hit.names.filter((x) => x.name.toLowerCase().includes(lower));
  }
  return null;
}

function remember(key: string, entry: CacheEntry): void {
  cache.set(key, entry);
  while (cache.size > MAX_ENTRIES) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) break;
    cache.delete(oldest);
  }
}

interface Windowed<T> {
  rows: T[];
  matched: number;
}

async function one(apiBase: string, kind: EntityKind, scope: string, q: string, signal: AbortSignal | undefined): Promise<CacheEntry> {
  const params = { q, limit: SUGGEST_LIMIT, sort: 'name' };
  const names: EntityName[] = [];
  let complete = true;
  const take = <T>(w: Windowed<T>, pick: (r: T) => string, what: string, limit = SUGGEST_LIMIT) => {
    const seen = new Set<string>();
    for (const r of w.rows) {
      const name = pick(r);
      if (seen.has(name)) continue;
      seen.add(name);
      names.push({ name, what });
      if (seen.size >= limit) break;
    }
    if (w.matched > seen.size) complete = false;
  };
  switch (kind) {
    case 'index': {
      const [idx, al, ds] = await Promise.all([
        api.get<Windowed<{ name: string }>>(`${apiBase}/indices`, params, signal),
        api.get<Windowed<{ alias: string }>>(`${apiBase}/aliases`, { q, limit: 200, sort: 'alias' }, signal).catch(() => null),
        api.get<Windowed<{ name: string }>>(`${apiBase}/data-streams`, params, signal).catch(() => null),
      ]);
      take(idx, (r) => r.name, 'index');
      if (ds) take(ds, (r) => r.name, 'data stream');
      if (al) take(al, (r) => r.alias, 'alias');
      break;
    }
    case 'alias':
      take(await api.get<Windowed<{ alias: string }>>(`${apiBase}/aliases`, { q, limit: 200, sort: 'alias' }, signal), (r) => r.alias, 'alias');
      break;
    case 'datastream':
      take(await api.get<Windowed<{ name: string }>>(`${apiBase}/data-streams`, params, signal), (r) => r.name, 'data stream');
      break;
    case 'policy':
      take(await api.get<Windowed<{ name: string }>>(`${apiBase}/ilm/policies`, params, signal), (r) => r.name, 'ILM policy');
      break;
    case 'template:index':
    case 'template:component':
    case 'template:legacy': {
      const t = kind === 'template:index' ? 'composable' : kind === 'template:component' ? 'component' : 'legacy';
      take(await api.get<Windowed<{ name: string }>>(`${apiBase}/templates/${t}`, params, signal), (r) => r.name, `${t} template`);
      break;
    }
    case 'repo': {
      const w = await api.get<{ repositories: { name: string }[] }>(`${apiBase}/repositories`, undefined, signal);
      const lower = q.toLowerCase();
      const all = w.repositories.map((r) => r.name).filter((n) => n.toLowerCase().includes(lower));
      take({ rows: all, matched: all.length }, (r) => r, 'repository');
      break;
    }
    case 'snapshot': {
      if (scope === '') return { at: Date.now(), names: [], complete: true };
      const w = await api.get<Windowed<{ name: string }>>(
        `${apiBase}/repositories/${encodeURIComponent(scope)}/snapshots`,
        params,
        signal,
      );
      take(w, (r) => r.name, 'snapshot');
      break;
    }
  }
  return { at: Date.now(), names, complete };
}

/**
 * Names of `kind` that contain `prefix`, at most [`SUGGEST_LIMIT`] per source. `scope` is the
 * repository of a snapshot name, empty otherwise. Resolves to an empty list when the account may
 * not list them (the console still works; it just has nothing to suggest).
 */
export async function fetchEntities(
  apiBase: string,
  kind: EntityKind,
  scope: string,
  prefix: string,
  signal?: AbortSignal,
): Promise<EntityName[]> {
  const now = Date.now();
  const cached = fromCache(apiBase, kind, scope, prefix, now);
  if (cached) return cached;
  const key = keyOf(apiBase, kind, scope, prefix.toLowerCase());
  let pending = inflight.get(key);
  if (!pending) {
    pending = one(apiBase, kind, scope, prefix, undefined)
      .then((entry) => {
        remember(key, entry);
        return entry;
      })
      .finally(() => inflight.delete(key));
    inflight.set(key, pending);
  }
  try {
    const entry = await Promise.race([
      pending,
      new Promise<never>((_, reject) => {
        signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')), { once: true });
      }),
    ]);
    return entry.names.slice(0, SUGGEST_LIMIT * 3);
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') throw e;
    return [];
  }
}
