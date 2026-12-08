/**
 * The thin adapter between `notify.ts` and the browser: permission, the Notification constructor,
 * the page state, and the remembered switch. Every access is guarded: a browser without the API,
 * a blocked storage, or a throwing constructor leaves the page working.
 */
import { deliver, type NotificationLike, type NotifyEnv, type NotifyEvent, type PermissionState } from './notify';
import { clusters } from './clusters.svelte';
import { loadNotifyEnabled } from './prefs';

type NotificationCtor = {
  new (title: string, options?: { body?: string; tag?: string }): NotificationLike;
  permission: string;
  requestPermission(): Promise<string>;
};

function ctor(): NotificationCtor | null {
  try {
    const n = (globalThis as { Notification?: unknown }).Notification;
    return typeof n === 'function' ? (n as NotificationCtor) : null;
  } catch {
    return null;
  }
}

export function readPermission(): PermissionState {
  const n = ctor();
  if (!n) return 'unsupported';
  try {
    const p = n.permission;
    return p === 'granted' || p === 'denied' ? p : 'default';
  } catch {
    return 'unsupported';
  }
}

/** Asks the browser for permission (call it from a click). Resolves to the state afterwards. */
export async function askPermission(): Promise<PermissionState> {
  const n = ctor();
  if (!n) return 'unsupported';
  try {
    await n.requestPermission();
  } catch {
    // the state read below tells what happened
  }
  return readPermission();
}

export function browserEnv(enabled: () => boolean = loadNotifyEnabled): NotifyEnv {
  return {
    enabled,
    permission: readPermission,
    hidden: () => typeof document !== 'undefined' && document.hidden,
    focused: () => typeof document === 'undefined' || typeof document.hasFocus !== 'function' || document.hasFocus(),
    create: (title, options) => {
      const n = ctor();
      if (!n) throw new Error('no Notification API');
      return new n(title, options);
    },
    focusTab: () => window.focus(),
  };
}

/** Notifies about an ended action when the user switched it on, the permission is granted, and the tab is not in front. */
export function notifyEnded(ev: NotifyEvent): boolean {
  return deliver(ev, browserEnv());
}

/** The cluster name as the top bar shows it. */
export function clusterLabel(ctx: { id: string; summary: { cluster_name: string } | null }): string {
  return ctx.summary?.cluster_name ?? clusters.nameOf(ctx.id) ?? (ctx.id.startsWith('m.') ? 'Manual URL' : ctx.id);
}
