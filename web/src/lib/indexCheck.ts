/**
 * Helpers for controls whose verdict depends on index names: asking the server for the account's
 * privileges on those names (batched and delayed), and the gate of an action that touches several
 * indices. See `accessSelection.ts` for the pure parts.
 */
import { access } from './access.svelte';
import type { ActionId } from './access';
import { MAX_CHECKED_NAMES, createCheckQueue, firstDenied } from './accessSelection';

const queue = createCheckQueue((names) => void access.checkIndices(names));

/** A Svelte action for rows of a virtual list: when the row appears its index is queued (`use:checkIndexRow={row.index}`). */
export function checkIndexRow(_node: Element, name: string): { update: (name: string) => void } {
  queue.add(name);
  return { update: (n) => queue.add(n) };
}

/** Asks for the privileges of `names` after a pause; returns the cleanup for `$effect`. */
export function checkIndicesSoon(names: readonly string[], delayMs = 300): () => void {
  const list = names.filter((n) => n !== '').slice(0, MAX_CHECKED_NAMES);
  if (list.length === 0) return () => {};
  const timer = setTimeout(() => void access.checkIndices(list), delayMs);
  return () => clearTimeout(timer);
}

export interface ScopedGate {
  disabled: boolean;
  reason: string | undefined;
  describedby: string | undefined;
  /** The index the verdict is about (for the matching `AccessReason`). */
  scope: string | undefined;
}

/** Off when ANY of `names` is a known "no" for `action` (a request touching all of them is refused as a whole). */
export function gateAny(action: ActionId, names: readonly string[], suffix?: string): ScopedGate {
  const first = firstDenied(names, (n) => access.can(action, n).allowed === false);
  if (first === undefined) return { disabled: false, reason: undefined, describedby: undefined, scope: undefined };
  return { ...access.gate(action, first, suffix), scope: first };
}
