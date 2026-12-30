/**
 * Index operations (ARCHITECTURE 5.3): request building, the confirm-dialog gating rules, the
 * NDJSON stream parser and the streaming client. Pure and DOM free except `runOp`, which needs
 * `fetch`; the parts that carry logic are unit tested (`ops.test.ts`).
 */

import type { IndexAction } from '../api-types/IndexAction';
import type { IndexFilter } from '../api-types/IndexFilter';
import type { IndexOpRequest } from '../api-types/IndexOpRequest';
import type { OpEvent } from '../api-types/OpEvent';
import type { OpFailure } from '../api-types/OpFailure';
import { ApiError, requestStream } from './api';
import { formatInt } from './format';
import { MAX_SELECTED_NAMES, type Selection } from './selection.svelte';

// ---------------------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------------------

export interface OpDef {
  action: IndexAction;
  label: string;
  /** Verb phrase for sentences: "Delete 3 indices". */
  verb: string;
  /** Past tense for results: "deleted". */
  past: string;
  /** Destructive: always confirmed, with a warning. */
  destructive: boolean;
  /** One line shown in the confirm dialog. */
  warning?: string;
  /** Has parameters (force merge). */
  hasParams?: boolean;
}

export const OPS: readonly OpDef[] = [
  { action: 'open', label: 'Open', verb: 'Open', past: 'opened', destructive: false },
  {
    action: 'close',
    label: 'Close',
    verb: 'Close',
    past: 'closed',
    destructive: true,
    warning:
      'Closed indices cannot be searched or written to, and their data is not available until they are opened again. Closing indices that are being written to can interrupt ingestion.',
  },
  {
    action: 'delete',
    label: 'Delete',
    verb: 'Delete',
    past: 'deleted',
    destructive: true,
    warning: 'Deleting an index permanently removes its data. This cannot be undone.',
  },
  { action: 'refresh', label: 'Refresh', verb: 'Refresh', past: 'refreshed', destructive: false },
  { action: 'flush', label: 'Flush', verb: 'Flush', past: 'flushed', destructive: false },
  {
    action: 'forcemerge',
    label: 'Force merge',
    verb: 'Force merge',
    past: 'force merged',
    destructive: false,
    hasParams: true,
    warning:
      'Force merge is I/O and CPU heavy and can slow down the cluster. Do not run it on indices that are still being written to.',
  },
  { action: 'clear_cache', label: 'Clear cache', verb: 'Clear the caches of', past: 'cache cleared', destructive: false },
];

export function opDef(action: IndexAction): OpDef {
  const d = OPS.find((o) => o.action === action);
  if (!d) throw new Error(`unknown action ${action}`);
  return d;
}

export interface ForceMergeParams {
  max_num_segments?: number | undefined;
  only_expunge_deletes?: boolean | undefined;
}

// ---------------------------------------------------------------------------------------
// Request building
// ---------------------------------------------------------------------------------------

/**
 * The request body for `POST indices/ops`. A names selection becomes `{names}` (1..1000), a
 * filter selection `{filter, expected_count}` with the count the user confirmed. Parameters are
 * only sent for force merge and only when valid.
 */
export function buildOpRequest(action: IndexAction, sel: Selection, params?: ForceMergeParams): IndexOpRequest {
  let target: IndexOpRequest['target'];
  if (sel.mode === 'names') {
    const names = [...sel.names];
    if (names.length === 0) throw new Error('No indices are selected.');
    if (names.length > MAX_SELECTED_NAMES) {
      throw new Error(`At most ${MAX_SELECTED_NAMES} indices can be sent by name; select all matching instead.`);
    }
    target = { names };
  } else {
    if (!Number.isInteger(sel.count) || sel.count < 1) throw new Error('The selection is empty.');
    const { q, health, status, shard_state } = sel.filter;
    target = { filter: { q, health, status, ...(shard_state ? { shard_state } : {}) }, expected_count: sel.count };
  }
  const out: Record<string, unknown> = {};
  if (action === 'forcemerge' && params) {
    const n = params.max_num_segments;
    if (n !== undefined) {
      if (!Number.isInteger(n) || n < 1) throw new Error('max_num_segments must be a whole number of at least 1.');
      out['max_num_segments'] = n;
    }
    if (params.only_expunge_deletes === true) out['only_expunge_deletes'] = true;
  }
  return { action, target, params: out };
}

/** Parses the text of the "max segments" field: empty = not set, otherwise an integer >= 1. */
export function parseMaxSegments(text: string): { ok: true; value: number | undefined } | { ok: false; message: string } {
  const t = text.trim();
  if (t === '') return { ok: true, value: undefined };
  if (!/^\d+$/.test(t) || Number(t) < 1 || Number(t) > 1_000_000) {
    return { ok: false, message: 'Enter a whole number of at least 1, or leave it empty.' };
  }
  return { ok: true, value: Number(t) };
}

// ---------------------------------------------------------------------------------------
// Confirm dialog rules
// ---------------------------------------------------------------------------------------

export function selectionCount(sel: Selection): number {
  return sel.mode === 'names' ? sel.names.size : sel.count;
}

/** Operations that open the confirm dialog: destructive ones, force merge, and anything on a filter selection. */
export function needsConfirm(action: IndexAction, sel: Selection): boolean {
  return opDef(action).destructive || action === 'forcemerge' || sel.mode === 'filter';
}

/**
 * What the user must type before the confirm button enables: the word `delete` for a delete of
 * named indices, the count for a delete of a filter selection, nothing for other actions.
 */
export function confirmPhrase(action: IndexAction, sel: Selection): string | null {
  if (action !== 'delete') return null;
  return sel.mode === 'filter' ? String(sel.count) : 'delete';
}

/** True when `typed` satisfies `phrase` (null = nothing needed). Counts accept thousands separators. */
export function isConfirmed(phrase: string | null, typed: string): boolean {
  if (phrase === null) return true;
  const t = typed.trim();
  if (/^\d+$/.test(phrase)) return t.replace(/[,\s  _]/g, '') === phrase;
  return t.toLowerCase() === phrase.toLowerCase();
}

/** The filter of a filter selection in words. */
export function describeFilter(f: IndexFilter): string {
  const parts: string[] = [];
  if (f.q) parts.push(`name ${f.q.includes('*') ? 'matches' : 'contains'} "${f.q}"`);
  if (f.health) parts.push(`health is ${f.health.split(',').join(' or ')}`);
  if (f.status) parts.push(`status is ${f.status.split(',').join(' or ')}`);
  if (f.shard_state) parts.push(`has a ${f.shard_state.split(',').join(' or ')} shard`);
  return parts.length === 0 ? 'all indices (no filter)' : parts.join(', and ');
}

export interface TargetPreview {
  /** "3 indices" or "48,213 indices". */
  countText: string;
  /** Names to list (at most `max`), alphabetical; empty for a filter selection. */
  names: string[];
  /** Names not listed. */
  more: number;
  /** For a filter selection: the filter in words. */
  filterText: string | null;
}

export function previewTarget(sel: Selection, max = 10): TargetPreview {
  const count = selectionCount(sel);
  const countText = `${formatInt(count)} ${count === 1 ? 'index' : 'indices'}`;
  if (sel.mode === 'filter') return { countText, names: [], more: 0, filterText: describeFilter(sel.filter) };
  const all = [...sel.names].sort();
  return { countText, names: all.slice(0, max), more: Math.max(0, all.length - max), filterText: null };
}

// ---------------------------------------------------------------------------------------
// NDJSON
// ---------------------------------------------------------------------------------------

function isNum(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

function isFailure(v: unknown): v is OpFailure {
  if (typeof v !== 'object' || v === null) return false;
  const o = v as Record<string, unknown>;
  return typeof o['index'] === 'string' && isNum(o['status']) && typeof o['reason'] === 'string';
}

/** Validates one decoded line; undefined for anything that is not a progress or result line. */
export function asOpEvent(v: unknown): OpEvent | undefined {
  if (typeof v !== 'object' || v === null) return undefined;
  const o = v as Record<string, unknown>;
  if (o['type'] === 'progress' && isNum(o['done']) && isNum(o['total']) && isNum(o['failed'])) {
    return { type: 'progress', done: o['done'], total: o['total'], failed: o['failed'] };
  }
  if (o['type'] === 'result' && isNum(o['done']) && Array.isArray(o['failed'])) {
    return { type: 'result', done: o['done'], failed: o['failed'].filter(isFailure) };
  }
  return undefined;
}

/**
 * Incremental NDJSON parser: feed it text pieces of any size (a line may arrive split over
 * several pieces, several lines in one piece); it returns the events of every completed line.
 * Blank lines and lines that are not valid events are skipped and counted in `skipped`.
 */
export class NdjsonParser {
  private buffer = '';
  skipped = 0;

  push(text: string): OpEvent[] {
    this.buffer += text;
    const out: OpEvent[] = [];
    let nl = this.buffer.indexOf('\n');
    while (nl >= 0) {
      this.take(this.buffer.slice(0, nl), out);
      this.buffer = this.buffer.slice(nl + 1);
      nl = this.buffer.indexOf('\n');
    }
    return out;
  }

  /** At the end of the stream: a last line without a trailing newline. */
  end(): OpEvent[] {
    const out: OpEvent[] = [];
    this.take(this.buffer, out);
    this.buffer = '';
    return out;
  }

  private take(line: string, out: OpEvent[]): void {
    const t = line.trim();
    if (t === '') return;
    try {
      const ev = asOpEvent(JSON.parse(t));
      if (ev) out.push(ev);
      else this.skipped++;
    } catch {
      this.skipped++;
    }
  }
}

// ---------------------------------------------------------------------------------------
// Streaming client
// ---------------------------------------------------------------------------------------

export interface OpProgress {
  done: number;
  total: number;
  failed: number;
}

export type OpOutcome =
  | { status: 'finished'; done: number; total: number; failed: OpFailure[] }
  /** The user cancelled: batches that already finished stay applied. */
  | { status: 'cancelled'; progress: OpProgress }
  /** The stream ended without a result line (connection lost). */
  | { status: 'interrupted'; progress: OpProgress };

/**
 * Runs an operation and reports progress. Errors before the stream starts (400, 403, 409, ...)
 * are thrown as `ApiError`; everything after that is in the outcome.
 */
export async function runOp(
  apiBase: string,
  req: unknown,
  onProgress: (p: OpProgress) => void,
  signal: AbortSignal,
  /** The streaming route (default: the bulk index operations; the bulk ILM change has its own). */
  path = 'indices/ops',
): Promise<OpOutcome> {
  let res: Response;
  try {
    res = await requestStream(`${apiBase}/${path}`, { method: 'POST', body: req, signal });
  } catch (e) {
    // cancelled before the server answered: nothing is known to have run
    if (e instanceof DOMException && e.name === 'AbortError') return { status: 'cancelled', progress: { done: 0, total: 0, failed: 0 } };
    throw e;
  }
  let last: OpProgress = { done: 0, total: 0, failed: 0 };
  let result: Extract<OpEvent, { type: 'result' }> | undefined;
  const parser = new NdjsonParser();
  const handle = (events: OpEvent[]) => {
    for (const ev of events) {
      if (ev.type === 'progress') {
        last = { done: ev.done, total: ev.total, failed: ev.failed };
        onProgress(last);
      } else {
        result = ev;
      }
    }
  };
  try {
    if (!res.body) {
      handle(parser.push(await res.text()));
    } else {
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        handle(parser.push(decoder.decode(value, { stream: true })));
      }
      handle(parser.push(decoder.decode()));
    }
    handle(parser.end());
  } catch (e) {
    if (signal.aborted || (e instanceof DOMException && e.name === 'AbortError')) {
      return { status: 'cancelled', progress: last };
    }
    // a broken connection in the middle of the stream
    if (result === undefined) return { status: 'interrupted', progress: last };
  }
  if (result) {
    const total = Math.max(last.total, result.done + result.failed.length);
    return { status: 'finished', done: result.done, total, failed: result.failed };
  }
  return signal.aborted ? { status: 'cancelled', progress: last } : { status: 'interrupted', progress: last };
}

// ---------------------------------------------------------------------------------------
// Errors and results
// ---------------------------------------------------------------------------------------

export interface OpErrorInfo {
  /** `conflict`: the selection changed (409 on expected_count). */
  kind: 'conflict' | 'forbidden' | 'other';
  title: string;
  detail: string;
  privilege: string | null;
}

/** The server's 409 text without its own "nothing was changed" (the dialog says that itself). */
export function conflictDetail(message: string): string {
  const t = message.replace(/[;,.]?\s*nothing was changed\.?/i, '').trim();
  const body = t === '' ? 'The indices matching the filter are no longer the ones you confirmed' : t.replace(/\.$/, '');
  return `${body}.`;
}

export function describeOpError(e: unknown): OpErrorInfo {
  if (e instanceof ApiError) {
    if (e.status === 409) {
      return {
        kind: 'conflict',
        title: 'The selection changed',
        detail: `${conflictDetail(e.message)} Nothing was changed. Review the selection and try again.`,
        privilege: null,
      };
    }
    if (e.kind === 'forbidden') {
      return { kind: 'forbidden', title: 'Insufficient permissions', detail: e.message, privilege: e.es?.privilege ?? null };
    }
    return { kind: 'other', title: e.status === 400 ? 'The request was refused' : 'The operation failed', detail: e.message, privilege: null };
  }
  return { kind: 'other', title: 'The operation failed', detail: e instanceof Error ? e.message : 'Unexpected error.', privilege: null };
}

/** Tab separated text of the failures, for the clipboard. */
export function failuresToText(failures: readonly OpFailure[]): string {
  return ['index\tstatus\treason', ...failures.map((f) => `${f.index}\t${f.status}\t${f.reason.replace(/[\t\r\n]+/g, ' ')}`)].join('\n');
}

/** One sentence for the end of a run, e.g. "Closed 48 of 50 indices; 2 failed." */
export function summarizeOutcome(def: Pick<OpDef, 'past'>, o: OpOutcome): string {
  const noun = (n: number) => (n === 1 ? 'index' : 'indices');
  if (o.status === 'finished') {
    const failed = o.failed.length;
    const head = `${def.past.charAt(0).toUpperCase()}${def.past.slice(1)} ${formatInt(o.done)} of ${formatInt(o.total)} ${noun(o.total)}`;
    return failed > 0 ? `${head}; ${formatInt(failed)} failed.` : `${head}.`;
  }
  const p = o.progress;
  const head = `${formatInt(p.done)} of ${formatInt(p.total)} ${noun(p.total)} ${def.past}, ${formatInt(p.failed)} failed so far`;
  return o.status === 'cancelled'
    ? `Cancelled. ${head}. Batches that already finished stay applied.`
    : `The connection ended before the final result. ${head}. Some batches may have been applied.`;
}
