/**
 * Sub-tabs of a screen that is split into sections (`#/c/<id>/ops/rates/nodes`): which section to
 * show for a route, and the remembered default (per section group, in localStorage, so a route
 * without a section opens the one the user used last).
 */
import { storage } from './storage';

/** The section to show: the one named in the route when valid, else the remembered one, else `fallback`. */
export function resolveSub<T extends string>(ids: readonly T[], explicit: string | undefined, remembered: string | null, fallback: T): T {
  const ok = (v: string | null | undefined): v is T => v !== null && v !== undefined && (ids as readonly string[]).includes(v);
  if (ok(explicit)) return explicit;
  return ok(remembered) ? remembered : fallback;
}

export function loadSub(key: string): string | null {
  return storage.get(key);
}

export function saveSub(key: string, id: string): void {
  storage.set(key, id);
}
