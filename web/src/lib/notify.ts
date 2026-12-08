/**
 * Browser notifications for long actions that end (opt-in). This file is the pure part: did an action
 * end, should a notification be shown, and what does it say. No DOM and no stores, so it can be
 * unit tested on its own; `notifyBrowser.ts` is the thin adapter to the Notification API.
 *
 * Nothing here polls: the screens that already follow an action (the Relocating tab, the force merge
 * monitor, the Snapshots Running view) hand over the last two answers they hold.
 */

export type NotifyKind = 'relocation' | 'forcemerge' | 'snapshot' | 'restore';

export interface NotifyEvent {
  kind: NotifyKind;
  /** Name of the cluster as the top bar shows it. */
  cluster: string;
  /** Index or snapshot names that ended (empty for a relocation, which is reported as a whole). */
  names: readonly string[];
}

/** `unsupported` when the browser has no Notification API. */
export type PermissionState = 'unsupported' | 'default' | 'granted' | 'denied';

/** How many names a body lists before it says "and N more". */
export const MAX_NAMES = 3;

/** The last active recovery finished: the active count went from more than zero to zero. */
export function relocationEnded(previous: number | null, next: number): boolean {
  return previous !== null && previous > 0 && next === 0;
}

/**
 * Keys that were there in the previous answer and are gone from the next one. `complete` is false
 * when the next answer is only a part of the list (a page or a cap): then a missing key proves
 * nothing and none is reported. No previous answer means nothing ended while we looked.
 */
export function keysGone(previous: readonly string[] | null, next: readonly string[], complete: boolean): string[] {
  if (previous === null || !complete) return [];
  const still = new Set(next);
  return previous.filter((k) => !still.has(k));
}

/** The minimal shape of a row of the force merge monitor. */
export interface MergeRowLike {
  index: string;
  phase: string;
}

/**
 * Indices whose force merge ended between two answers of the monitor: running in the previous
 * answer (any phase but `ended`) and, in the next one, shown as `ended` or, when the next answer
 * holds every row (`complete`), no longer listed.
 */
export function mergesEnded(previous: readonly MergeRowLike[] | null, next: readonly MergeRowLike[], complete: boolean): string[] {
  if (previous === null) return [];
  const nextPhase = new Map(next.map((r) => [r.index, r.phase]));
  const out: string[] = [];
  for (const r of previous) {
    if (r.phase === 'ended') continue;
    const now = nextPhase.get(r.index);
    if (now === 'ended' || (now === undefined && complete)) out.push(r.index);
  }
  return out;
}

export interface NotifyState {
  enabled: boolean;
  permission: PermissionState;
  /** The tab is hidden (`document.hidden`). */
  hidden: boolean;
  /** The window has focus. */
  focused: boolean;
}

/** A visible, focused tab already shows the result, so a notification is only for the others. */
export function shouldNotify(s: NotifyState): boolean {
  return s.enabled && s.permission === 'granted' && (s.hidden || !s.focused);
}

/** `a, b and 2 more` (three names at most are listed). */
export function summarizeNames(names: readonly string[], max = MAX_NAMES): string {
  if (names.length <= max) {
    if (names.length <= 1) return names[0] ?? '';
    return `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`;
  }
  const rest = names.length - max;
  return `${names.slice(0, max).join(', ')} and ${rest} more`;
}

export interface Notice {
  title: string;
  body: string;
  /** A second notification with the same tag replaces the first. */
  tag: string;
}

/** The words of a notification: names of the cluster, indices, and snapshots only. */
export function buildNotice(ev: NotifyEvent): Notice {
  const tag = `aperio-${ev.kind}-${ev.cluster}`;
  const names = summarizeNames(ev.names);
  switch (ev.kind) {
    case 'relocation':
      return { title: 'Relocation finished', body: `Cluster ${ev.cluster}: no shard is being recovered any more.`, tag };
    case 'forcemerge':
      return {
        title: 'Force merge finished',
        body: `Cluster ${ev.cluster}: the force merge of ${names} is not running any more.`,
        tag,
      };
    case 'snapshot':
      return { title: 'Snapshot finished', body: `Cluster ${ev.cluster}: ${names} is not running any more.`, tag };
    case 'restore':
      return {
        title: 'Restore finished',
        body: `Cluster ${ev.cluster}: the restore of ${names} is not running any more.`,
        tag,
      };
  }
}

/** What a created notification offers the adapter: a click handler slot and a way to close it. */
export interface NotificationLike {
  onclick: ((ev: unknown) => void) | null;
  close(): void;
}

/** Everything `deliver` needs from the browser, so a test can hand in fakes. */
export interface NotifyEnv {
  enabled(): boolean;
  permission(): PermissionState;
  hidden(): boolean;
  focused(): boolean;
  create(title: string, options: { body: string; tag: string }): NotificationLike;
  /** Brings the tab to the front. */
  focusTab(): void;
}

/**
 * Shows the notification of `ev` when the rules allow it. A click focuses the tab and closes the
 * notification. Returns true when a notification was created. Never throws.
 */
export function deliver(ev: NotifyEvent, env: NotifyEnv): boolean {
  try {
    if (!shouldNotify({ enabled: env.enabled(), permission: env.permission(), hidden: env.hidden(), focused: env.focused() })) {
      return false;
    }
    const n = buildNotice(ev);
    const note = env.create(n.title, { body: n.body, tag: n.tag });
    note.onclick = () => {
      try {
        env.focusTab();
        note.close();
      } catch {
        // nothing more to do
      }
    };
    return true;
  } catch {
    return false;
  }
}

/** The status line next to the switch, in plain words. */
export function permissionText(permission: PermissionState, enabled: boolean): string {
  switch (permission) {
    case 'unsupported':
      return 'This browser has no notifications, so this switch does nothing here.';
    case 'denied':
      return 'Blocked: the browser refuses notifications from this site. To allow them, open the site settings of the browser (in most browsers the icon next to the address), set Notifications to Allow, and switch this on again.';
    case 'default':
      return 'Not asked yet: the browser asks for permission when you switch this on.';
    case 'granted':
      return enabled ? 'Allowed. You are notified when a watched action ends while this tab is in the background.' : 'Allowed in the browser, switched off here.';
  }
}

export const NOTIFY_LABEL = 'Notify me when a long action finishes';

export const NOTIFY_HINT =
  'Shows a browser notification when a relocation, a force merge, a snapshot, or a restore ends while this tab is not in front. Aperio only sees an action end while the screen that follows it is open in a tab: the Relocating tab, the force merge monitor of the Running tasks tab, or the Running view of Snapshots. No server sends anything. The notification names the cluster and the indices or snapshots, nothing else. It is off until you switch it on, and the browser is asked for permission only then.';
