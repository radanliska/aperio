/**
 * Client state of the extended debug mode (a property of the aperio server, not an Elasticsearch
 * privilege). Holds the latest `GET api/debug` answer and keeps the browser recorder (`diag.ts`)
 * in step with it: debug on (from a load, a toggle, or the `X-Aperio-Debug` header of any answer)
 * enables the recorder, off disables it. A failed load leaves the store empty and everything off;
 * the error is only shown on the Diagnostics screen.
 */
import type { ClientDebugAck } from '../api-types/ClientDebugAck';
import type { DebugStatus } from '../api-types/DebugStatus';
import type { DebugToggle } from '../api-types/DebugToggle';
import { api, apiUrl, request, requestStream, setDebugHeaderObserver, type DebugHeaderLevel } from './api';
import * as diag from './diag';

/** A mismatch between the header and the status reloads the status at most this often. */
export const RELOAD_MIN_MS = 10_000;
export const DEFAULT_BUNDLE_NAME = 'aperio-diagnostics.json';

/** The file name of a `Content-Disposition` header, cleaned to safe characters; the default when it has none. */
export function bundleFilename(disposition: string | null | undefined): string {
  if (!disposition) return DEFAULT_BUNDLE_NAME;
  let raw: string | undefined;
  const star = /filename\*\s*=\s*(?:UTF-8|utf-8)''([^;]+)/.exec(disposition);
  if (star?.[1]) {
    try {
      raw = decodeURIComponent(star[1].trim());
    } catch {
      raw = star[1].trim();
    }
  } else {
    raw = /filename\s*=\s*"?([^";]+)"?/i.exec(disposition)?.[1]?.trim();
  }
  const clean = (raw ?? '').replace(/[^A-Za-z0-9._-]/g, '_').replace(/^\.+/, '').slice(0, 100);
  return clean || DEFAULT_BUNDLE_NAME;
}

/** Hands a blob to the browser as a file download. */
function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.rel = 'noopener';
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

class DebugStore {
  /** The latest status, or null: not loaded yet, or the load failed (everything stays off). */
  status = $state.raw<DebugStatus | null>(null);
  /** The last failure of a load, toggle, or download; shown on the Diagnostics screen only. */
  error = $state.raw<unknown>(null);
  loading = $state(false);
  /** A toggle is in flight. */
  busy = $state(false);
  downloading = $state(false);

  private fetchedAt = $state(0);
  private clock = $state(0);
  private tickers = 0;
  private tickTimer: ReturnType<typeof setInterval> | undefined;
  private reloadTimer: ReturnType<typeof setTimeout> | undefined;
  private lastLoadAt = 0;
  private inflight: Promise<void> | null = null;

  constructor() {
    setDebugHeaderObserver((level) => this.onHeader(level));
    diag.configure({ send: (batch) => request<ClientDebugAck>('api/debug/client', { method: 'POST', body: batch, noAuthRedirect: true }) });
  }

  get enabled(): boolean {
    return this.status?.enabled === true;
  }

  /** Seconds until the automatic switch-off: the value of the last fetch minus the local time since (the ticker runs only while the screen is open). */
  get remainingSeconds(): number | null {
    const s = this.status;
    if (!s || s.remaining_seconds === null) return null;
    return Math.max(0, s.remaining_seconds - Math.floor((this.clock - this.fetchedAt) / 1000));
  }

  /** URL of the diagnostic bundle (same-origin, cookie session). */
  get bundleUrl(): string {
    return apiUrl('api/debug/bundle');
  }

  /** The level a switch-on uses when the user picks none. */
  get defaultLevel(): 'debug' | 'trace' {
    const l = this.status?.configured_level;
    return l === 'trace' ? 'trace' : 'debug';
  }

  /** GET api/debug. Concurrent calls share one request. Never throws. */
  load(): Promise<void> {
    this.inflight ??= this.doLoad().finally(() => {
      this.inflight = null;
    });
    return this.inflight;
  }

  private async doLoad(): Promise<void> {
    this.lastLoadAt = Date.now();
    this.loading = true;
    try {
      this.apply(await api.get<DebugStatus>('api/debug'));
      this.error = null;
    } catch (e) {
      this.error = e;
      this.status = null;
      diag.disable();
    } finally {
      this.loading = false;
    }
  }

  /** PUT api/debug. Resolves true on success; on failure `error` holds the server's message (403 when the toggle is not allowed). */
  async setEnabled(enabled: boolean, level?: 'debug' | 'trace'): Promise<boolean> {
    if (this.busy) return false;
    this.busy = true;
    this.error = null;
    try {
      const body: DebugToggle = { enabled, level: enabled ? (level ?? this.defaultLevel) : null };
      this.apply(await api.put<DebugStatus>('api/debug', body));
      return true;
    } catch (e) {
      this.error = e;
      return false;
    } finally {
      this.busy = false;
    }
  }

  /**
   * Sends the buffered browser events, then downloads the bundle. Resolves with the file name, or
   * null on failure (`error` is set).
   */
  async download(): Promise<string | null> {
    if (this.downloading) return null;
    this.downloading = true;
    this.error = null;
    try {
      await diag.flushNow();
      const res = await requestStream('api/debug/bundle', { method: 'GET', accept: 'application/json' });
      const blob = await res.blob();
      const name = bundleFilename(res.headers.get('content-disposition'));
      saveBlob(blob, name);
      return name;
    } catch (e) {
      this.error = e;
      return null;
    } finally {
      this.downloading = false;
    }
  }

  /** Forgets everything and switches the recorder off (sign-out, lost session). */
  reset(): void {
    clearTimeout(this.reloadTimer);
    this.reloadTimer = undefined;
    this.status = null;
    this.error = null;
    diag.disable();
  }

  /** Starts the one-second ticker that moves `remainingSeconds`; call it while the Diagnostics screen is mounted. Returns the stop function. */
  startTicker(): () => void {
    this.tickers++;
    this.clock = Date.now();
    this.tickTimer ??= setInterval(() => this.tick(), 1000);
    let stopped = false;
    return () => {
      if (stopped) return;
      stopped = true;
      if (--this.tickers <= 0) {
        this.tickers = 0;
        clearInterval(this.tickTimer);
        this.tickTimer = undefined;
      }
    };
  }

  private tick(): void {
    this.clock = Date.now();
    // The automatic switch-off is the server's decision: ask once it should have happened.
    if (this.status?.enabled && this.remainingSeconds === 0) this.requestReload();
  }

  private apply(s: DebugStatus): void {
    this.status = s;
    this.fetchedAt = Date.now();
    this.clock = this.fetchedAt;
    this.lastLoadAt = this.fetchedAt;
    if (s.enabled) diag.enable(s.level === 'trace' ? 'trace' : 'debug');
    else diag.disable();
  }

  /** Every answer of the server says whether debug mode is on (`X-Aperio-Debug`); a difference from what we hold reloads the status. */
  private onHeader(level: DebugHeaderLevel): void {
    if (this.loading || this.busy) return; // the answer of that call is applied next
    if (level !== null) diag.enable(level);
    if ((level !== null) !== this.enabled) this.requestReload();
  }

  /** One reload, at most once per `RELOAD_MIN_MS`: now when the last one is old enough, else when it is. */
  private requestReload(): void {
    if (this.loading || this.busy || this.reloadTimer !== undefined) return;
    const wait = this.lastLoadAt + RELOAD_MIN_MS - Date.now();
    if (wait <= 0) {
      void this.load();
      return;
    }
    this.reloadTimer = setTimeout(() => {
      this.reloadTimer = undefined;
      void this.load();
    }, wait);
  }
}

export const debug = new DebugStore();
