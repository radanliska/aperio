/**
 * The access store (ARCHITECTURE 5.25): one answer to "may this account do X?" for every control.
 *
 *   access.can('settings.write')              -> { allowed: true | false | 'unknown', reason? }
 *   access.can('index.delete', 'logs-2026')   -> the same for an index
 *
 * Seeded from `GET /capabilities` (and `/capabilities/indices` for index dialogs), and updated
 * when a request is refused: a 403 of the application (Elasticsearch's refusal of a valid
 * account; a bad password is another error kind and never lands here) marks the action it
 * belonged to. Learned refusals are kept for the browser session (`sessionStorage`, in try/catch)
 * and forgotten at sign-in and when the cluster changes. A success of the same action clears the
 * refusal again. An unknown action stays enabled: Elasticsearch decides.
 */
import type { Capabilities } from '../api-types/Capabilities';
import type { IndexCapabilities } from '../api-types/IndexCapabilities';
import { ApiError, api, clusterIdOfPath, setRequestObserver } from './api';
import {
  ACTIONS,
  type ActionId,
  type Classified,
  type Refusal,
  type Verdict,
  classifyRequest,
  clip,
  isActionId,
  isReadAction,
  reasonId,
  reasonText,
  verdictKey,
} from './access';

const STORAGE_PREFIX = 'ap.access.v1:';
/** Learned refusals kept per cluster. */
const MAX_LEARNED = 200;
/** How long an index check is reused. */
const INDEX_CHECK_MS = 30_000;

/** The refusals of one cluster, as they are stored. */
export type Learned = Record<string, Refusal>;

/** One row of the "Limited access" panel. */
export interface DeniedAction {
  key: string;
  action: ActionId;
  scope?: string;
  reason: string;
  source: 'capabilities' | 'refusal';
  /** `read` for the actions that only read. */
  kind: 'read' | 'write';
  path?: string;
}

function session(): Storage | null {
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

function readLearned(cluster: string): Learned {
  try {
    const raw = session()?.getItem(STORAGE_PREFIX + cluster);
    if (!raw) return {};
    const v: unknown = JSON.parse(raw);
    if (typeof v !== 'object' || v === null || Array.isArray(v)) return {};
    const out: Learned = {};
    for (const [k, r] of Object.entries(v as Record<string, unknown>)) {
      const id = k.split('@')[0] ?? '';
      if (!isActionId(id) || typeof r !== 'object' || r === null) continue;
      const rec = r as Partial<Refusal>;
      if (typeof rec.status !== 'number' || typeof rec.message !== 'string') continue;
      out[k] = { status: rec.status, message: rec.message, kind: rec.kind === 'read' ? 'read' : 'write', path: String(rec.path ?? '') };
    }
    return out;
  } catch {
    return {};
  }
}

function writeLearned(cluster: string, learned: Learned): void {
  try {
    const s = session();
    if (!s) return;
    if (Object.keys(learned).length === 0) s.removeItem(STORAGE_PREFIX + cluster);
    else s.setItem(STORAGE_PREFIX + cluster, JSON.stringify(learned));
  } catch {
    // storage full or blocked: the in-memory copy is enough
  }
}

class AccessStore {
  /** Cluster the verdicts belong to. */
  cluster = $state<string | null>(null);
  /** `capabilities` of the cluster, or null before they arrived or when they failed. */
  caps = $state.raw<Capabilities | null>(null);
  learned = $state.raw<Learned>({});
  /** Index checks: index name -> privilege -> verdict. */
  private indexVerdicts = $state.raw<Readonly<Record<string, Readonly<Record<string, boolean | null>>>>>({});
  private indexAsked = new Map<string, number>();
  private loading: AbortController | undefined;

  constructor() {
    setRequestObserver((event) => this.observe(event));
  }

  /** Starts a cluster: forgets everything of the previous one, then loads the capabilities. */
  async load(cluster: string): Promise<void> {
    if (this.cluster !== cluster) this.reset(cluster, false);
    this.loading?.abort();
    const abort = new AbortController();
    this.loading = abort;
    try {
      const caps = await api.get<Capabilities>(`api/c/${encodeURIComponent(cluster)}/capabilities`, undefined, abort.signal);
      if (abort.signal.aborted || this.cluster !== cluster) return;
      this.caps = caps;
    } catch {
      // Unknown is the safe answer: every control stays enabled and Elasticsearch decides.
      if (!abort.signal.aborted && this.cluster === cluster) this.caps = null;
    }
  }

  /** Forgets the verdicts of `cluster` (sign-in, cluster change); `clearStorage` also drops the session copy. */
  reset(cluster: string, clearStorage = true): void {
    this.loading?.abort();
    this.cluster = cluster;
    this.caps = null;
    this.indexVerdicts = {};
    this.indexAsked.clear();
    if (clearStorage) {
      this.learned = {};
      writeLearned(cluster, {});
    } else {
      this.learned = readLearned(cluster);
    }
  }

  /** Sign-in (application or cluster): forgets every verdict of every cluster. */
  resetAll(): void {
    this.loading?.abort();
    try {
      const s = session();
      if (s) {
        const keys: string[] = [];
        for (let i = 0; i < s.length; i++) {
          const key = s.key(i);
          if (key?.startsWith(STORAGE_PREFIX)) keys.push(key);
        }
        for (const key of keys) s.removeItem(key);
      }
    } catch {
      // blocked storage: nothing to clear
    }
    this.caps = null;
    this.learned = {};
    this.indexVerdicts = {};
    this.indexAsked.clear();
  }

  /** Index privileges of `names` (names or patterns) for the dialogs that act on an index. */
  async checkIndices(names: readonly string[]): Promise<void> {
    const cluster = this.cluster;
    if (!cluster) return;
    const now = Date.now();
    const todo = [...new Set(names)].filter((n) => n && now - (this.indexAsked.get(n) ?? 0) > INDEX_CHECK_MS).slice(0, 50);
    if (todo.length === 0) return;
    for (const n of todo) this.indexAsked.set(n, now);
    try {
      const res = await api.get<IndexCapabilities>(`api/c/${encodeURIComponent(cluster)}/capabilities/indices`, { names: todo.join(',') });
      if (this.cluster !== cluster) return;
      this.indexVerdicts = { ...this.indexVerdicts, ...res.names };
    } catch {
      for (const n of todo) this.indexAsked.delete(n);
    }
  }

  /** The verdict for `action`, for the index `scope` when the action is index-scoped. */
  can(action: ActionId, scope?: string): Verdict {
    const learned = this.learned[verdictKey(action, scope)];
    if (learned) {
      return { allowed: false, reason: reasonText(action, learned), need: ACTIONS[action].need, source: 'refusal' };
    }
    const info = ACTIONS[action];
    if (info.indexScoped) {
      const priv = info.indexPrivilege;
      const row = scope !== undefined ? this.indexVerdicts[scope] : undefined;
      const v = priv !== undefined && row ? row[priv] : undefined;
      if (v === false) return { allowed: false, reason: reasonText(action), need: info.need, source: 'capabilities' };
      return { allowed: v === true ? true : 'unknown' };
    }
    const v = this.caps?.capabilities[action];
    if (v === false) return { allowed: false, reason: reasonText(action), need: info.need, source: 'capabilities' };
    return { allowed: v === true ? true : 'unknown' };
  }

  /**
   * What a control needs: `disabled` is true only for a known "no"; `reason` is the sentence;
   * `describedby` is the id of the `AccessReason` that carries it (set only when disabled).
   */
  gate(action: ActionId, scope?: string, suffix?: string): { disabled: boolean; reason: string | undefined; describedby: string | undefined } {
    const v = this.can(action, scope);
    if (v.allowed !== false) return { disabled: false, reason: undefined, describedby: undefined };
    return { disabled: true, reason: v.reason, describedby: reasonId(action, scope, suffix) };
  }

  /** Everything that is known to be off, for the panel: capabilities that said no, then refusals. */
  denied(): DeniedAction[] {
    const out: DeniedAction[] = [];
    const seen = new Set<string>();
    for (const [key, refusal] of Object.entries(this.learned)) {
      const [id, scope] = key.split('@');
      if (!id || !isActionId(id)) continue;
      seen.add(key);
      const row: DeniedAction = { key, action: id, reason: reasonText(id, refusal), source: 'refusal', kind: refusal.kind, path: refusal.path };
      if (scope !== undefined) row.scope = scope;
      out.push(row);
    }
    for (const [id, v] of Object.entries(this.caps?.capabilities ?? {})) {
      if (v !== false || !isActionId(id) || seen.has(id)) continue;
      out.push({ key: id, action: id, reason: reasonText(id), source: 'capabilities', kind: isReadAction(id) ? 'read' : 'write' });
    }
    return out;
  }

  /** Records a refusal of `action` (for each index of `scopes`), as the request observer does. */
  learn(c: Classified, error: ApiError): void {
    const cluster = this.cluster;
    if (!cluster) return;
    const refusal: Refusal = {
      status: error.status,
      message: clip(error.es?.reason ?? error.message),
      kind: c.kind,
      path: c.path,
    };
    const next: Learned = { ...this.learned };
    const info = ACTIONS[c.action];
    const keys = info.indexScoped && c.scopes.length > 0 ? c.scopes.map((s) => verdictKey(c.action, s)) : [verdictKey(c.action)];
    for (const k of keys) next[k] = refusal;
    this.setLearned(cluster, next);
  }

  private setLearned(cluster: string, learned: Learned): void {
    const keys = Object.keys(learned);
    if (keys.length > MAX_LEARNED) {
      for (const k of keys.slice(0, keys.length - MAX_LEARNED)) delete learned[k];
    }
    this.learned = learned;
    writeLearned(cluster, learned);
  }

  /** A write succeeded: the account may do it after all. */
  forget(c: Classified): void {
    const cluster = this.cluster;
    if (!cluster) return;
    const info = ACTIONS[c.action];
    const keys = info.indexScoped && c.scopes.length > 0 ? c.scopes.map((s) => verdictKey(c.action, s)) : [verdictKey(c.action)];
    if (!keys.some((k) => k in this.learned)) return;
    const next: Learned = { ...this.learned };
    for (const k of keys) delete next[k];
    this.setLearned(cluster, next);
  }

  /** The request observer of `api.ts`. */
  private observe(event: { method: string; path: string; body: unknown; error?: unknown }): void {
    const id = clusterIdOfPath(event.path);
    if (id === undefined || id !== this.cluster) return;
    const c = classifyRequest(event.method, event.path, event.body);
    if (!c) return;
    if (event.error === undefined) {
      if (c.kind === 'write') this.forget(c);
      return;
    }
    // A refused action of a valid account (the application tells it from bad credentials).
    if (event.error instanceof ApiError && event.error.kind === 'forbidden') this.learn(c, event.error);
  }

  /** The action of a refused request, for components that call `learn` themselves (bulk streams). */
  learnFailure(action: ActionId, scopes: readonly string[], status: number, message: string): void {
    const cluster = this.cluster;
    if (!cluster) return;
    const next: Learned = { ...this.learned };
    const refusal: Refusal = { status, message: clip(message), kind: 'write', path: '' };
    const keys = ACTIONS[action].indexScoped && scopes.length > 0 ? scopes.map((s) => verdictKey(action, s)) : [verdictKey(action)];
    for (const k of keys) next[k] = refusal;
    this.setLearned(cluster, next);
  }
}

export const access = new AccessStore();
