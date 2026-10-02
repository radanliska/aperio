/**
 * What the access store's verdicts mean for a selection of indices (the Indices screen's
 * operations bar and its result dialog). Pure and DOM free; see `accessSelection.test.ts`.
 */
import type { IndexAction } from '../api-types/IndexAction';
import type { OpFailure } from '../api-types/OpFailure';
import type { ActionId } from './access';
import type { IlmWrite } from './ilm';
import type { Selection } from './selection.svelte';

/** Index verdicts are asked for at most this many explicit names (the same cap as `checkIndices`). */
export const MAX_CHECKED_NAMES = 50;

/** The access action an index operation belongs to (refresh, flush, force merge and clear cache share one). */
export function opActionId(action: IndexAction): ActionId {
  switch (action) {
    case 'open':
      return 'index.open';
    case 'close':
      return 'index.close';
    case 'delete':
      return 'index.delete';
    default:
      return 'index.maintenance';
  }
}

/** The names to ask the server about: an explicit selection of at most 50 names; a filter or a bigger one has none. */
export function checkableNames(sel: Selection): string[] {
  if (sel.mode !== 'names' || sel.names.size === 0 || sel.names.size > MAX_CHECKED_NAMES) return [];
  return [...sel.names].sort();
}

/**
 * The first name when EVERY name is a known "no" (the operation can do nothing at all), otherwise
 * undefined. A selection where only some names are denied keeps the operation enabled.
 */
export function firstWhenAllDenied(names: readonly string[], isDenied: (name: string) => boolean): string | undefined {
  if (names.length === 0) return undefined;
  for (const n of names) if (!isDenied(n)) return undefined;
  return names[0];
}

/** The access action of an ILM write, and the index it concerns for the index-scoped ones. */
export function ilmWriteAction(write: Pick<IlmWrite, 'kind' | 'subject'>): { action: ActionId; scope?: string } {
  switch (write.kind) {
    case 'start':
    case 'stop':
      return { action: 'ilm.operate' };
    case 'put_policy':
    case 'delete_policy':
      return { action: 'ilm.policy.write' };
    default:
      return { action: 'ilm.index', scope: write.subject };
  }
}

/** The first name that is a known "no" (a request that touches it is refused as a whole), or undefined. */
export function firstDenied(names: readonly string[], isDenied: (name: string) => boolean): string | undefined {
  return names.find(isDenied);
}

/** One refusal text and the indices it concerned. */
export interface ForbiddenGroup {
  message: string;
  names: string[];
}

/** Per-index failures with status 403, grouped by their reason, at most `max` names in all. */
export function forbiddenGroups(failures: readonly OpFailure[], max = 100): ForbiddenGroup[] {
  const byMessage = new Map<string, string[]>();
  let taken = 0;
  for (const f of failures) {
    if (f.status !== 403) continue;
    if (taken >= max) break;
    const list = byMessage.get(f.reason);
    if (list) list.push(f.index);
    else byMessage.set(f.reason, [f.index]);
    taken++;
  }
  return [...byMessage].map(([message, names]) => ({ message, names }));
}

/**
 * Collects index names and hands them over in batches after a pause: rows that scroll into view
 * (a virtual table) each ask for their own verdict, and one request answers many of them.
 */
export function createCheckQueue(run: (names: string[]) => void, delayMs = 250, max = MAX_CHECKED_NAMES) {
  let pending = new Set<string>();
  let timer: ReturnType<typeof setTimeout> | undefined;

  function flush(): void {
    timer = undefined;
    const names = [...pending];
    pending = new Set();
    for (let i = 0; i < names.length; i += max) run(names.slice(i, i + max));
  }

  return {
    add(name: string): void {
      if (name === '') return;
      pending.add(name);
      if (timer === undefined) timer = setTimeout(flush, delayMs);
    },
    cancel(): void {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
      pending = new Set();
    },
  };
}
