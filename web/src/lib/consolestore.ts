/**
 * History and saved requests of the REST console, kept in `localStorage` through the safe
 * wrapper (`storage.ts`): when storage is missing or blocked the console still works, it just
 * forgets. Pure functions over a small store interface so they can be tested without a browser.
 */
import type { ConsoleMethod } from './console';
import { METHODS } from './console';

export const HISTORY_LIMIT = 50;
export const SAVED_LIMIT = 200;
/** Bodies larger than this are not stored in the history (the entry keeps its method and path). */
export const MAX_STORED_BODY = 100 * 1024;
/** All history bodies together stay under this; the oldest entries lose their body first. */
export const HISTORY_BODY_BUDGET = 1024 * 1024;

export const KEY_HISTORY = 'ap.console.history';
export const KEY_SAVED = 'ap.console.saved';
export const KEY_DRAFT = 'ap.console.draft';

export interface StoreLike {
  getJson<T>(key: string, fallback: T): T;
  setJson(key: string, value: unknown): void;
  remove(key: string): void;
}

export interface RequestDraft {
  method: ConsoleMethod;
  path: string;
  body: string;
}

export interface HistoryEntry extends RequestDraft {
  id: string;
  /** Epoch milliseconds. */
  at: number;
  /** The status Elasticsearch answered with, when the request got an answer. */
  status?: number;
  /** The body was too large to be kept (see `MAX_STORED_BODY`). */
  bodyOmitted?: boolean;
}

export interface SavedEntry extends RequestDraft {
  id: string;
  name: string;
}

let counter = 0;
export function newId(now: number): string {
  counter += 1;
  return `${now.toString(36)}-${counter.toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
}

function isMethod(v: unknown): v is ConsoleMethod {
  return typeof v === 'string' && (METHODS as readonly string[]).includes(v);
}

function isDraft(v: unknown): v is RequestDraft {
  if (typeof v !== 'object' || v === null) return false;
  const r = v as Record<string, unknown>;
  return isMethod(r['method']) && typeof r['path'] === 'string' && typeof r['body'] === 'string';
}

function cleanHistory(raw: unknown): HistoryEntry[] {
  if (!Array.isArray(raw)) return [];
  const out: HistoryEntry[] = [];
  for (const item of raw) {
    if (!isDraft(item)) continue;
    const r = item as unknown as Record<string, unknown>;
    if (typeof r['id'] !== 'string' || typeof r['at'] !== 'number') continue;
    const entry: HistoryEntry = { id: r['id'], at: r['at'], method: item.method, path: item.path, body: item.body };
    if (typeof r['status'] === 'number') entry.status = r['status'];
    if (r['bodyOmitted'] === true) entry.bodyOmitted = true;
    out.push(entry);
    if (out.length >= HISTORY_LIMIT) break;
  }
  return out;
}

export function loadHistory(store: StoreLike): HistoryEntry[] {
  return cleanHistory(store.getJson<unknown>(KEY_HISTORY, []));
}

export function saveHistory(store: StoreLike, list: readonly HistoryEntry[]): void {
  store.setJson(KEY_HISTORY, list);
}

/**
 * The history after sending a request: the new entry first; an earlier identical request (same
 * method, path, and body) is dropped so a repeat moves to the top instead of filling the list;
 * at most `HISTORY_LIMIT` entries; a large body is not kept; the bodies together stay within
 * `HISTORY_BODY_BUDGET`, the oldest losing theirs first.
 */
export function pushHistory(list: readonly HistoryEntry[], request: RequestDraft, now: number, status?: number): HistoryEntry[] {
  const tooBig = request.body.length > MAX_STORED_BODY;
  const entry: HistoryEntry = {
    id: newId(now),
    at: now,
    method: request.method,
    path: request.path,
    body: tooBig ? '' : request.body,
  };
  if (status !== undefined) entry.status = status;
  if (tooBig) entry.bodyOmitted = true;
  const rest = list.filter(
    (e) => !(e.method === entry.method && e.path === entry.path && (e.bodyOmitted ? tooBig : e.body === entry.body && !tooBig)),
  );
  const next = [entry, ...rest].slice(0, HISTORY_LIMIT);
  let total = 0;
  return next.map((e, i) => {
    total += e.body.length;
    if (i > 0 && total > HISTORY_BODY_BUDGET && e.body !== '') {
      total -= e.body.length;
      return { ...e, body: '', bodyOmitted: true };
    }
    return e;
  });
}

export function removeHistory(list: readonly HistoryEntry[], id: string): HistoryEntry[] {
  return list.filter((e) => e.id !== id);
}

function cleanSaved(raw: unknown): SavedEntry[] {
  if (!Array.isArray(raw)) return [];
  const out: SavedEntry[] = [];
  for (const item of raw) {
    if (!isDraft(item)) continue;
    const r = item as unknown as Record<string, unknown>;
    if (typeof r['id'] !== 'string' || typeof r['name'] !== 'string' || r['name'] === '') continue;
    out.push({ id: r['id'], name: r['name'], method: item.method, path: item.path, body: item.body });
    if (out.length >= SAVED_LIMIT) break;
  }
  return out;
}

export function loadSaved(store: StoreLike): SavedEntry[] {
  return cleanSaved(store.getJson<unknown>(KEY_SAVED, []));
}

export function saveSaved(store: StoreLike, list: readonly SavedEntry[]): void {
  store.setJson(KEY_SAVED, list);
}

export const MAX_NAME_LENGTH = 80;

/** Saves a request under a name (trimmed, at most `MAX_NAME_LENGTH`): a saved request with the same name is replaced. Returns null for a blank name. */
export function addSaved(list: readonly SavedEntry[], name: string, request: RequestDraft, now: number): SavedEntry[] | null {
  const clean = name.trim().slice(0, MAX_NAME_LENGTH);
  if (clean === '') return null;
  const entry: SavedEntry = { id: newId(now), name: clean, method: request.method, path: request.path, body: request.body };
  return [entry, ...list.filter((e) => e.name !== clean)].slice(0, SAVED_LIMIT);
}

export function removeSaved(list: readonly SavedEntry[], id: string): SavedEntry[] {
  return list.filter((e) => e.id !== id);
}

/** The request that was open when the page was left (restored on the next visit), or null. */
export function loadDraft(store: StoreLike): RequestDraft | null {
  const raw = store.getJson<unknown>(KEY_DRAFT, null);
  return isDraft(raw) ? { method: raw.method, path: raw.path, body: raw.body } : null;
}

export function saveDraft(store: StoreLike, draft: RequestDraft): void {
  if (draft.body.length > MAX_STORED_BODY) store.setJson(KEY_DRAFT, { ...draft, body: '' });
  else store.setJson(KEY_DRAFT, draft);
}
