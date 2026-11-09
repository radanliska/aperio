import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

/** A minimal browser: localStorage, a root element with attributes, and a controllable media query. */
function setupBrowser(opts: { stored?: Record<string, string>; osDark?: boolean }) {
  const store = new Map<string, string>(Object.entries(opts.stored ?? {}));
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
  });
  const attrs = new Map<string, string>();
  vi.stubGlobal('document', {
    documentElement: { setAttribute: (k: string, v: string) => attrs.set(k, v), getAttribute: (k: string) => attrs.get(k) ?? null },
  });
  let listener: ((e: { matches: boolean }) => void) | undefined;
  vi.stubGlobal('matchMedia', () => ({
    matches: opts.osDark === true,
    addEventListener: (_: string, l: (e: { matches: boolean }) => void) => (listener = l),
  }));
  return { store, attrs, fireOs: (dark: boolean) => listener?.({ matches: dark }) };
}

async function freshStore() {
  vi.resetModules();
  return (await import('./theme.svelte')).theme;
}

describe('theme store', () => {
  beforeEach(() => vi.resetModules());
  afterEach(() => vi.unstubAllGlobals());

  it('defaults to system and follows the OS, including later changes', async () => {
    const b = setupBrowser({ osDark: false });
    const theme = await freshStore();
    theme.start();
    expect(theme.choice).toBe('system');
    expect(b.attrs.get('data-theme')).toBe('light');
    b.fireOs(true);
    expect(b.attrs.get('data-theme')).toBe('dark');
  });

  it('keeps the user choice in localStorage and it beats the server default', async () => {
    const b = setupBrowser({ osDark: false });
    const theme = await freshStore();
    theme.start();
    theme.serverDefault = 'dark';
    theme.setChoice('light');
    expect(b.store.get('ap.theme')).toBe('light');
    expect(theme.resolved).toBe('light');
    expect(b.attrs.get('data-theme')).toBe('light');
    b.fireOs(true); // an OS change does not matter for an explicit choice
    expect(b.attrs.get('data-theme')).toBe('light');
  });

  it('restores a stored choice and ignores garbage', async () => {
    setupBrowser({ stored: { 'ap.theme': 'dark' } });
    expect((await freshStore()).choice).toBe('dark');
    vi.unstubAllGlobals();
    setupBrowser({ stored: { 'ap.theme': 'purple' } });
    expect((await freshStore()).choice).toBe('system');
  });

  it('applies the server default when the user has no choice, and caches it', async () => {
    const b = setupBrowser({});
    vi.doMock('./api', () => ({ request: async () => ({ theme: 'dark' }) }));
    const theme = await freshStore();
    theme.start();
    await theme.loadServerDefault();
    expect(theme.choice).toBe('dark');
    expect(b.attrs.get('data-theme')).toBe('dark');
    expect(b.store.get('ap.theme.default')).toBe('dark');
    expect(b.store.has('ap.theme')).toBe(false);
  });

  it('keeps the cached default when the server cannot be reached', async () => {
    setupBrowser({ stored: { 'ap.theme.default': 'light' } });
    vi.doMock('./api', () => ({
      request: async () => {
        throw new Error('down');
      },
    }));
    const theme = await freshStore();
    await theme.loadServerDefault();
    expect(theme.choice).toBe('light');
  });
});
