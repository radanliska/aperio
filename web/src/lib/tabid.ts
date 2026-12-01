/**
 * The identity of one browser tab (ARCHITECTURE 4.2). The id lives in `sessionStorage` (it survives a
 * reload and is not shared between tabs), travels in the header `X-Aperio-Tab` of every cluster request,
 * and names the server-side cookie of the tab. It is not a secret: it only selects which cookie of the
 * browser belongs to this tab. If `sessionStorage` is blocked the id lives in memory for this page load.
 */

export const TAB_ID_KEY = 'ap.tab.id';
export const TAB_CLUSTER_KEY = 'ap.tab.cluster';
export const TAB_HEADER = 'X-Aperio-Tab';

const TAB_ID_RE = /^[A-Za-z0-9_-]{16,64}$/;

/** The server accepts 16 to 64 characters of `[A-Za-z0-9_-]`. */
export function isValidTabId(v: unknown): v is string {
  return typeof v === 'string' && TAB_ID_RE.test(v);
}

function base64Url(bytes: Uint8Array): string {
  let bin = '';
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** 24 random bytes as base64url: 32 characters. */
export function newTabId(random: (n: number) => Uint8Array = (n) => crypto.getRandomValues(new Uint8Array(n))): string {
  return base64Url(random(24));
}

function store(): Storage | null {
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

function readKey(key: string): string | null {
  try {
    return store()?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

function writeKey(key: string, value: string | null): void {
  try {
    const s = store();
    if (!s) return;
    if (value === null) s.removeItem(key);
    else s.setItem(key, value);
  } catch {
    // blocked or full: the in-memory copy still works for this page load
  }
}

let memoryId: string | null = null;
let memoryCluster: string | null = null;
/** True when the id was created (or replaced) in this page load. */
let born = false;

/** The id of this tab; created on first use. */
export function getTabId(): string {
  if (memoryId !== null) return memoryId;
  const stored = readKey(TAB_ID_KEY);
  if (isValidTabId(stored)) {
    memoryId = stored;
    return stored;
  }
  return replaceTabId();
}

/** A new id for this tab (a duplicated tab must not share the id, and so the cookie, of its origin). */
export function replaceTabId(): string {
  const id = newTabId();
  memoryId = id;
  born = true;
  writeKey(TAB_ID_KEY, id);
  setTabCluster(null);
  return id;
}

/** True when this page load made up the id of its tab (a tab with no history of its own). */
export function isNewborn(): boolean {
  getTabId();
  return born;
}

/** The cluster this tab last signed in to (basic mode), or null. */
export function getTabCluster(): string | null {
  return memoryCluster ?? readKey(TAB_CLUSTER_KEY);
}

export function setTabCluster(id: string | null): void {
  memoryCluster = id;
  writeKey(TAB_CLUSTER_KEY, id);
}

/** Forget everything in memory (tests). */
export function resetTabIdForTests(): void {
  memoryId = null;
  memoryCluster = null;
  born = false;
}

/**
 * The note on the sign-in form of `cluster` when this tab is signed in to ANOTHER cluster, or null.
 * `nameOf` gives the display name (the id is the fallback).
 */
export function signInNote(cluster: string, tabCluster: string | null, nameOf: (id: string) => string | undefined): string | null {
  if (!tabCluster || tabCluster === cluster) return null;
  const name = nameOf(tabCluster) ?? tabCluster;
  return `In this tab you are signed in to ${name}. Signing in here signs you out of it in this tab.`;
}

/** May this page load try to inherit a sign-in? Only a newborn tab, once, for a cluster with its own credentials. */
export function shouldTryInherit(s: { newborn: boolean; tried: boolean; mode: string | undefined }): boolean {
  return s.newborn && !s.tried && s.mode === 'basic';
}
