import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  buildNotice,
  deliver,
  keysGone,
  mergesEnded,
  permissionText,
  relocationEnded,
  shouldNotify,
  summarizeNames,
  type NotificationLike,
  type NotifyEnv,
} from './notify';
import { askPermission, browserEnv, notifyEnded, readPermission } from './notifyBrowser';
import { loadNotifyEnabled, saveNotifyEnabled } from './prefs';

describe('did an action end', () => {
  it('relocation: only a drop from active to none counts', () => {
    expect(relocationEnded(3, 0)).toBe(true);
    expect(relocationEnded(1, 0)).toBe(true);
    expect(relocationEnded(0, 0)).toBe(false);
    expect(relocationEnded(null, 0)).toBe(false);
    expect(relocationEnded(3, 2)).toBe(false);
    expect(relocationEnded(0, 4)).toBe(false);
  });

  it('keysGone: keys missing from a complete next answer, nothing without a previous one or from a partial one', () => {
    expect(keysGone(['a', 'b'], ['b'], true)).toEqual(['a']);
    expect(keysGone(['a', 'b'], ['a', 'b', 'c'], true)).toEqual([]);
    expect(keysGone(null, [], true)).toEqual([]);
    expect(keysGone(['a'], [], false)).toEqual([]);
  });

  it('mergesEnded: running to ended, or to absent from a complete answer', () => {
    const run = [
      { index: 'a', phase: 'final' },
      { index: 'b', phase: 'preparing' },
      { index: 'c', phase: 'ended' },
    ];
    expect(mergesEnded(null, run, true)).toEqual([]);
    expect(mergesEnded(run, run, true)).toEqual([]);
    const next = [
      { index: 'a', phase: 'ended' },
      { index: 'b', phase: 'preparing' },
      { index: 'c', phase: 'ended' },
    ];
    expect(mergesEnded(run, next, true)).toEqual(['a']);
    expect(mergesEnded(run, [{ index: 'b', phase: 'waiting' }], true)).toEqual(['a']);
    // a page that does not hold every row proves nothing about a missing index
    expect(mergesEnded(run, [{ index: 'b', phase: 'waiting' }], false)).toEqual([]);
    // an already ended row is not reported again
    expect(mergesEnded(next, next, true)).toEqual([]);
  });
});

describe('should we notify', () => {
  const base = { enabled: true, permission: 'granted' as const, hidden: true, focused: false };
  it('needs the opt-in, the permission, and a tab that is not in front', () => {
    expect(shouldNotify(base)).toBe(true);
    expect(shouldNotify({ ...base, hidden: false, focused: false })).toBe(true);
    expect(shouldNotify({ ...base, hidden: true, focused: true })).toBe(true);
    expect(shouldNotify({ ...base, hidden: false, focused: true })).toBe(false);
    expect(shouldNotify({ ...base, enabled: false })).toBe(false);
    expect(shouldNotify({ ...base, permission: 'default' })).toBe(false);
    expect(shouldNotify({ ...base, permission: 'denied' })).toBe(false);
    expect(shouldNotify({ ...base, permission: 'unsupported' })).toBe(false);
  });
});

describe('the words', () => {
  it('lists up to three names and counts the rest', () => {
    expect(summarizeNames([])).toBe('');
    expect(summarizeNames(['a'])).toBe('a');
    expect(summarizeNames(['a', 'b'])).toBe('a and b');
    expect(summarizeNames(['a', 'b', 'c'])).toBe('a, b and c');
    expect(summarizeNames(['a', 'b', 'c', 'd', 'e'])).toBe('a, b, c and 2 more');
  });

  it('titles and bodies carry the cluster and the names only', () => {
    expect(buildNotice({ kind: 'relocation', cluster: 'prod', names: [] })).toEqual({
      title: 'Relocation finished',
      body: 'Cluster prod: no shard is being recovered any more.',
      tag: 'aperio-relocation-prod',
    });
    const fm = buildNotice({ kind: 'forcemerge', cluster: 'prod', names: ['logs-1', 'logs-2'] });
    expect(fm.title).toBe('Force merge finished');
    expect(fm.body).toBe('Cluster prod: the force merge of logs-1 and logs-2 is not running any more.');
    expect(buildNotice({ kind: 'snapshot', cluster: 'prod', names: ['nightly in repo'] }).title).toBe('Snapshot finished');
    expect(buildNotice({ kind: 'restore', cluster: 'prod', names: ['idx'] }).title).toBe('Restore finished');
  });

  it('the permission text says what to do', () => {
    expect(permissionText('unsupported', false)).toContain('no notifications');
    expect(permissionText('denied', true)).toContain('Blocked');
    expect(permissionText('denied', true)).toContain('Allow');
    expect(permissionText('default', false)).toContain('Not asked');
    expect(permissionText('granted', true)).toContain('Allowed');
    expect(permissionText('granted', false)).toContain('switched off');
  });
});

function fakeEnv(over: Partial<NotifyEnv> = {}) {
  const created: { title: string; options: { body: string; tag: string }; note: NotificationLike & { closed: boolean } }[] = [];
  const focus = vi.fn();
  const env: NotifyEnv = {
    enabled: () => true,
    permission: () => 'granted',
    hidden: () => true,
    focused: () => false,
    create: (title, options) => {
      const note = { onclick: null as NotificationLike['onclick'], closed: false, close() { this.closed = true; } };
      created.push({ title, options, note });
      return note;
    },
    focusTab: focus,
    ...over,
  };
  return { env, created, focus };
}

describe('deliver', () => {
  const ev = { kind: 'forcemerge' as const, cluster: 'prod', names: ['logs-1'] };

  it('creates one notification and a click focuses the tab and closes it', () => {
    const { env, created, focus } = fakeEnv();
    expect(deliver(ev, env)).toBe(true);
    expect(created).toHaveLength(1);
    expect(created[0]?.title).toBe('Force merge finished');
    expect(created[0]?.options.tag).toBe('aperio-forcemerge-prod');
    created[0]?.note.onclick?.({});
    expect(focus).toHaveBeenCalledTimes(1);
    expect(created[0]?.note.closed).toBe(true);
  });

  it('does nothing while the tab is in front, or off, or not allowed', () => {
    for (const over of [
      { hidden: () => false, focused: () => true },
      { enabled: () => false },
      { permission: () => 'denied' as const },
    ]) {
      const { env, created } = fakeEnv(over);
      expect(deliver(ev, env)).toBe(false);
      expect(created).toHaveLength(0);
    }
  });

  it('a throwing constructor leaves the page working', () => {
    const { env } = fakeEnv({
      create: () => {
        throw new Error('boom');
      },
    });
    expect(deliver(ev, env)).toBe(false);
  });
});

describe('the browser adapter with a fake Notification', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    try {
      localStorage.clear();
    } catch {
      // no storage in this environment
    }
  });

  it('without the API the permission is unsupported and nothing is created', async () => {
    vi.stubGlobal('Notification', undefined);
    expect(readPermission()).toBe('unsupported');
    expect(await askPermission()).toBe('unsupported');
    expect(notifyEnded({ kind: 'relocation', cluster: 'c', names: [] })).toBe(false);
  });

  it('asks for permission and reads the answer', async () => {
    const requestPermission = vi.fn(() => {
      Fake.permission = 'granted';
      return Promise.resolve('granted');
    });
    class Fake {
      static permission = 'default';
      static requestPermission = requestPermission;
    }
    vi.stubGlobal('Notification', Fake);
    expect(readPermission()).toBe('default');
    expect(await askPermission()).toBe('granted');
    expect(requestPermission).toHaveBeenCalledTimes(1);
    expect(readPermission()).toBe('granted');
  });

  it('a denied permission stays denied', async () => {
    class Fake {
      static permission = 'denied';
      static requestPermission = () => Promise.resolve('denied');
    }
    vi.stubGlobal('Notification', Fake);
    expect(await askPermission()).toBe('denied');
  });

  it('notifies through the constructor when everything allows it', () => {
    const calls: { title: string; options: unknown }[] = [];
    class Fake {
      static permission = 'granted';
      static requestPermission = () => Promise.resolve('granted');
      onclick: unknown = null;
      constructor(title: string, options: unknown) {
        calls.push({ title, options });
      }
      close(): void {}
    }
    vi.stubGlobal('Notification', Fake);
    const env = browserEnv(() => true);
    // jsdom or node: the page is "visible", so force the hidden state through the env
    const hidden = { ...env, hidden: () => true, focused: () => false };
    expect(deliver({ kind: 'snapshot', cluster: 'prod', names: ['n in r'] }, hidden)).toBe(true);
    expect(calls).toEqual([{ title: 'Snapshot finished', options: { body: 'Cluster prod: n in r is not running any more.', tag: 'aperio-snapshot-prod' } }]);
  });

  it('the switch is off by default and remembered', () => {
    expect(loadNotifyEnabled()).toBe(false);
    saveNotifyEnabled(true);
    expect(loadNotifyEnabled()).toBe(true);
    saveNotifyEnabled(false);
    expect(loadNotifyEnabled()).toBe(false);
  });
});
