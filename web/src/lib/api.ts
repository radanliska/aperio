/**
 * Typed fetch wrapper for the aperio backend.
 *
 * The backend may be mounted under a sub-path (server.base_path), so no URL is ever
 * absolute-from-root. Everything resolves against document.baseURI (the page URL or
 * a <base href>), e.g. apiUrl('api/healthz') -> https://host/aperio/api/healthz.
 */

export const CSRF_HEADER = 'X-Requested-With';
export const CSRF_VALUE = 'aperio';

/** Resolve a path against the page base. Leading slashes are stripped to stay relative to the base. */
export function resolveUrl(path: string, base?: string): string {
  const baseUri = base ?? (typeof document !== 'undefined' ? document.baseURI : 'http://localhost/');
  return new URL(path.replace(/^\/+/, ''), baseUri).toString();
}

export function apiUrl(path: string, query?: Record<string, string | number | boolean | undefined>, base?: string): string {
  const url = new URL(resolveUrl(path, base));
  if (query) {
    for (const [k, v] of Object.entries(query)) {
      if (v !== undefined) url.searchParams.set(k, String(v));
    }
  }
  return url.toString();
}

import type { Diagnosis } from '../api-types/Diagnosis';
import type { EsErrorInfo } from '../api-types/EsErrorInfo';
import type { ErrorKind } from '../api-types/ErrorKind';
import { parseAgeSecs, parseDataState, type DataStateEvent } from './staleness';
import { TAB_HEADER, getTabId } from './tabid';
import { isOn as diagOn, now as diagNow, record as diagRecord, routePath } from './diag';

export type ApiErrorKind =
  | 'unauthorized'
  | 'cluster_unauthenticated'
  | 'invalid_credentials'
  | 'forbidden'
  | 'http'
  | 'network';

export class ApiError extends Error {
  readonly kind: ApiErrorKind;
  /** HTTP status, or 0 for network failures. */
  readonly status: number;
  /** Machine-readable error type if the server provided one (ES `type` or our `code`). */
  readonly type: string | undefined;
  /** The server's error kind (`{"error":{"kind"}}`), when the body had one. */
  readonly serverKind: ErrorKind | undefined;
  /** Details of the Elasticsearch error, when ES answered (privilege on a 403). */
  readonly es: EsErrorInfo | undefined;
  /** What the connection doctor made of the failure (plain-words cause and fix), when the server had one. */
  readonly diagnosis: Diagnosis | undefined;
  /** The `Retry-After` header of the answer in milliseconds (429), when it had one. */
  readonly retryAfterMs: number | undefined;
  /** The request path that failed (`api/c/x/ilm/policies`), without the query, when known. */
  readonly path: string | undefined;
  /** The request method that failed, when known. */
  readonly method: string | undefined;

  constructor(
    kind: ApiErrorKind,
    status: number,
    message: string,
    type?: string,
    extra?: { serverKind?: ErrorKind; es?: EsErrorInfo; diagnosis?: Diagnosis; retryAfterMs?: number; path?: string; method?: string },
  ) {
    super(message);
    this.name = 'ApiError';
    this.kind = kind;
    this.status = status;
    this.type = type;
    this.serverKind = extra?.serverKind;
    this.es = extra?.es;
    this.diagnosis = extra?.diagnosis;
    this.retryAfterMs = extra?.retryAfterMs;
    this.path = extra?.path;
    this.method = extra?.method;
  }

  get isUnauthorized(): boolean {
    return this.kind === 'unauthorized';
  }
  /** 401 `cluster_unauthenticated`: the cluster needs (new) credentials; never the application login. */
  get isClusterUnauthenticated(): boolean {
    return this.kind === 'cluster_unauthenticated';
  }
  /** 401 `invalid_credentials`: the cluster sign-in form was answered with a wrong username or password. */
  get isInvalidCredentials(): boolean {
    return this.kind === 'invalid_credentials';
  }
  get isForbidden(): boolean {
    return this.kind === 'forbidden';
  }
}

interface ParsedError {
  message: string;
  type?: string;
  serverKind?: ErrorKind;
  es?: EsErrorInfo;
  diagnosis?: Diagnosis;
}

const ERROR_KINDS: readonly string[] = [
  'bad_request',
  'unauthorized',
  'forbidden',
  'not_found',
  'conflict',
  'es_error',
  'unavailable',
  'internal',
  'cluster_unauthenticated',
  'invalid_credentials',
  'confirmation_required',
  'invalid_tab_id',
  'edit_blocked',
];

function parseEsInfo(v: unknown): EsErrorInfo | undefined {
  if (!isRecord(v) || typeof v['status'] !== 'number') return undefined;
  return {
    status: v['status'],
    type: str(v['type']) ?? null,
    reason: str(v['reason']) ?? null,
    privilege: str(v['privilege']) ?? null,
  };
}

/** The diagnosis of an error body, when it has the shape; anything else is dropped (the raw message is always shown). */
function parseDiagnosis(v: unknown): Diagnosis | undefined {
  const cause = (c: unknown): Diagnosis['primary'] | undefined => {
    if (!isRecord(c) || typeof c['code'] !== 'string' || typeof c['uncertainty'] !== 'string') return undefined;
    const params = Array.isArray(c['params'])
      ? c['params'].filter((x): x is { name: string; value: string } => isRecord(x) && typeof x['name'] === 'string' && typeof x['value'] === 'string')
      : [];
    return { code: c['code'], uncertainty: c['uncertainty'] as Diagnosis['primary']['uncertainty'], params };
  };
  if (!isRecord(v)) return undefined;
  const primary = cause(v['primary']);
  if (!primary) return undefined;
  const also = Array.isArray(v['also_possible']) ? v['also_possible'].map(cause).filter((c): c is Diagnosis['primary'] => c !== undefined) : [];
  return { primary, also_possible: also };
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function str(v: unknown): string | undefined {
  return typeof v === 'string' && v.length > 0 ? v : undefined;
}

/**
 * Understands the shapes we can get back:
 *  - Elasticsearch: {"error":{"type":"...","reason":"...","root_cause":[...]},"status":403}
 *  - ours:          {"error":{"code":"...","message":"..."}}, {"error":"text"}, {"message":"text"}
 * Falls back to the raw text (truncated) for non-JSON bodies.
 */
export function parseErrorBody(text: string): ParsedError | undefined {
  const trimmed = text.trim();
  if (!trimmed) return undefined;
  let body: unknown;
  try {
    body = JSON.parse(trimmed);
  } catch {
    return { message: trimmed.slice(0, 500) };
  }
  if (!isRecord(body)) return undefined;
  const err = body['error'];
  if (typeof err === 'string') return { message: err };
  if (isRecord(err)) {
    const rootCause = Array.isArray(err['root_cause']) ? err['root_cause'][0] : undefined;
    const message =
      str(err['reason']) ??
      (isRecord(rootCause) ? str(rootCause['reason']) : undefined) ??
      str(err['message']);
    if (message) {
      const out: ParsedError = { message };
      const kind = str(err['kind']);
      const es = parseEsInfo(err['es']);
      const type = str(err['type']) ?? str(err['code']) ?? es?.type ?? undefined;
      if (type !== undefined) out.type = type;
      if (kind !== undefined && ERROR_KINDS.includes(kind)) out.serverKind = kind as ErrorKind;
      if (es !== undefined) out.es = es;
      const diagnosis = parseDiagnosis(err['diagnosis']);
      if (diagnosis !== undefined) out.diagnosis = diagnosis;
      return out;
    }
  }
  const message = str(body['message']);
  return message ? { message } : undefined;
}

function defaultMessage(status: number): string {
  switch (status) {
    case 401:
      return 'Not signed in or the session has expired.';
    case 403:
      return 'Insufficient permissions.';
    default:
      return `Request failed with HTTP ${status}.`;
  }
}

export interface RequestOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'DELETE' | 'PATCH';
  query?: Record<string, string | number | boolean | undefined>;
  body?: unknown;
  signal?: AbortSignal;
  /** Override the base for URL resolution (tests). */
  base?: string;
  /** Do not call the global 401 handler (the login request itself). */
  noAuthRedirect?: boolean;
  /** Extra request headers (the background prefetch marker). */
  headers?: Record<string, string>;
}

type UnauthorizedHandler = () => void;
let unauthorizedHandler: UnauthorizedHandler | undefined;

/**
 * Called for a 401 that means "our own session is gone" (`unauthorized` without `es`), except for
 * requests with `noAuthRedirect`. One handler at a time.
 */
export function setUnauthorizedHandler(handler: UnauthorizedHandler | undefined): void {
  unauthorizedHandler = handler;
}

type ClusterAuthHandler = (clusterId: string | undefined) => void;
let clusterAuthHandler: ClusterAuthHandler | undefined;

/**
 * Called for a 401 `cluster_unauthenticated` (the cluster in the request path needs credentials).
 * `clusterId` is the `{c}` of `api/c/{c}/...`, undefined for other paths. One handler at a time.
 */
export function setClusterAuthHandler(handler: ClusterAuthHandler | undefined): void {
  clusterAuthHandler = handler;
}

/** One finished request, as the observer sees it: `error` is set when it failed. */
export interface RequestEvent {
  method: string;
  path: string;
  body: unknown;
  error?: unknown;
}

type RequestObserver = (event: RequestEvent) => void;
let requestObserver: RequestObserver | undefined;

/**
 * Called after every request with its outcome (the access store learns refusals from it). It
 * never sees credentials: the body of a sign-in request is not passed on. One observer at a time.
 */
export function setRequestObserver(observer: RequestObserver | undefined): void {
  requestObserver = observer;
}

function observe(method: string, path: string, opts: RequestOptions, error?: unknown): void {
  if (!requestObserver || /\/session\/?$|\/connection-test\/?$/.test(path)) return;
  try {
    const event: RequestEvent = { method, path, body: opts.body };
    if (error !== undefined) event.error = error;
    requestObserver(event);
  } catch {
    // an observer must never break a request
  }
}

/** Value of the `X-Aperio-Debug` header: the level while extended debug mode is on, null (no header) while it is off. */
export type DebugHeaderLevel = 'debug' | 'trace' | null;

type DebugHeaderObserver = (level: DebugHeaderLevel) => void;
let debugHeaderObserver: DebugHeaderObserver | undefined;

/**
 * Called after every answer of the server with the `X-Aperio-Debug` header (`debug` or `trace`, or
 * null when the header is missing), so the client learns about debug mode being switched on or off
 * by anybody without polling. One observer at a time. It never throws and costs one header read.
 */
export function setDebugHeaderObserver(observer: DebugHeaderObserver | undefined): void {
  debugHeaderObserver = observer;
}

type DataStateListener = (event: DataStateEvent) => void;
const dataStateListeners = new Set<DataStateListener>();

/**
 * Calls `listener` with the data state of every answer of a cluster route that carries
 * `X-Aperio-Data-State` (stale-while-revalidate, ARCHITECTURE 3.7). Returns the unsubscribe function.
 */
export function onDataState(listener: DataStateListener): () => void {
  dataStateListeners.add(listener);
  return () => dataStateListeners.delete(listener);
}

function noteDataState(res: Response, path: string): void {
  if (dataStateListeners.size === 0 || !isClusterPath(path)) return;
  const state = parseDataState(res.headers.get('x-aperio-data-state'));
  if (state === null) return;
  const event: DataStateEvent = { clusterId: clusterIdOfPath(path), state, ageSecs: parseAgeSecs(res.headers.get('x-aperio-data-age')) };
  for (const l of [...dataStateListeners]) {
    try {
      l(event);
    } catch {
      // a listener must never break a request
    }
  }
}

function noteDebugHeader(res: Response): void {
  if (!debugHeaderObserver) return;
  try {
    const v = res.headers.get('x-aperio-debug');
    debugHeaderObserver(v === 'debug' || v === 'trace' ? v : null);
  } catch {
    // an observer must never break a request
  }
}

/** The debug endpoints are not recorded (they would record themselves). */
const DEBUG_PATH = /^\/*api\/debug(\/|\?|$)/;

/** Extended debug mode: one `api` event per finished request (a no-op while it is off; never a body, header, or query). */
function traceRequest(t0: number, method: string, path: string, status: number, error?: unknown): void {
  if (t0 < 0 || !diagOn() || DEBUG_PATH.test(path)) return;
  try {
    const data: Record<string, string | number | boolean | null> = {
      method,
      path: routePath(path),
      status,
      ms: Math.max(0, Math.round(diagNow() - t0)),
    };
    if (error instanceof ApiError) {
      data['error'] = error.kind;
      if (error.serverKind) data['server_kind'] = error.serverKind;
      if (error.es) data['es_status'] = error.es.status;
    } else if (error instanceof DOMException && error.name === 'AbortError') {
      data['error'] = 'aborted';
    } else if (error !== undefined) {
      data['error'] = 'other';
    }
    diagRecord('api', data);
  } catch {
    // diagnostics never break a request
  }
}

/** What a 401 means (ARCHITECTURE 4.2). */
export type UnauthorizedClass =
  /** The application session is gone: show the application login. */
  | 'application'
  /** The cluster needs credentials: show that cluster's sign-in (or the "no authentication" notice). */
  | 'cluster'
  /** The cluster sign-in form got a wrong username or password: only that form shows it. */
  | 'invalid_credentials'
  /** Elasticsearch itself rejected the credentials of a login-mode cluster: shown as an error. */
  | 'elasticsearch';

export function classifyUnauthorized(info: { serverKind?: ErrorKind | undefined; es?: EsErrorInfo | undefined } | undefined): UnauthorizedClass {
  if (info?.serverKind === 'cluster_unauthenticated') return 'cluster';
  if (info?.serverKind === 'invalid_credentials') return 'invalid_credentials';
  if (info?.es !== undefined) return 'elasticsearch';
  return 'application';
}

/** True for a cluster route (`api/c/...`): those requests carry the tab id (ARCHITECTURE 4.2). */
export function isClusterPath(path: string): boolean {
  return /^\/*api\/c\//.test(path);
}

/** The `{c}` of `api/c/{c}/...`, or undefined. */
export function clusterIdOfPath(path: string): string | undefined {
  const m = /^\/*api\/c\/([^/?#]+)/.exec(path);
  if (!m?.[1]) return undefined;
  try {
    return decodeURIComponent(m[1]);
  } catch {
    return m[1];
  }
}

function parseRetryAfterMs(v: string | null): number | undefined {
  if (!v) return undefined;
  const s = Number(v);
  return Number.isFinite(s) && s >= 0 ? Math.min(s, 3600) * 1000 : undefined;
}

/** Builds the ApiError of a non-OK response, and calls the 401 handlers that apply. */
async function failure(res: Response, path: string, opts: RequestOptions): Promise<ApiError> {
  const method = opts.method ?? 'GET';
  // The body is what tells the three kinds of 401 apart. If it cannot be read, the kind is unknown:
  // an abort (the cluster shell cancels its requests the moment one of them said "sign in") must
  // never be mistaken for "no kind = the application session is gone".
  let text = '';
  let readable = true;
  try {
    text = await res.text();
  } catch {
    if (opts.signal?.aborted) throw new DOMException('The request was aborted.', 'AbortError');
    readable = false;
  }
  const parsed = parseErrorBody(text);
  const message = parsed?.message ?? defaultMessage(res.status);
  let kind: ApiErrorKind = res.status === 403 ? 'forbidden' : 'http';
  if (res.status === 401) {
    const cls = classifyUnauthorized(parsed);
    kind = cls === 'cluster' ? 'cluster_unauthenticated' : cls === 'invalid_credentials' ? 'invalid_credentials' : 'unauthorized';
    if (!opts.noAuthRedirect && readable) {
      if (cls === 'application') unauthorizedHandler?.();
      else if (cls === 'cluster') clusterAuthHandler?.(clusterIdOfPath(path));
    }
  }
  const extra: { serverKind?: ErrorKind; es?: EsErrorInfo; diagnosis?: Diagnosis; retryAfterMs?: number; path?: string; method?: string } = {
    path: path.split('?')[0] ?? path,
    method,
  };
  if (parsed?.serverKind) extra.serverKind = parsed.serverKind;
  if (parsed?.es) extra.es = parsed.es;
  if (parsed?.diagnosis) extra.diagnosis = parsed.diagnosis;
  const retry = parseRetryAfterMs(res.headers.get('retry-after'));
  if (retry !== undefined) extra.retryAfterMs = retry;
  return new ApiError(kind, res.status, message, parsed?.type, extra);
}

export async function request<T>(path: string, opts: RequestOptions = {}): Promise<T> {
  const method = opts.method ?? 'GET';
  const headers: Record<string, string> = { Accept: 'application/json' };
  const init: RequestInit = { method, headers, credentials: 'same-origin' };
  if (method !== 'GET') {
    headers[CSRF_HEADER] = CSRF_VALUE;
  }
  if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    init.body = JSON.stringify(opts.body);
  }
  if (opts.signal) init.signal = opts.signal;
  if (opts.headers) Object.assign(headers, opts.headers);
  if (isClusterPath(path)) headers[TAB_HEADER] = getTabId();

  const t0 = diagOn() ? diagNow() : -1;
  let res: Response;
  try {
    res = await fetch(apiUrl(path, opts.query, opts.base), init);
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') {
      traceRequest(t0, method, path, 0, e);
      throw e;
    }
    const error = new ApiError('network', 0, 'Cannot reach the server.');
    traceRequest(t0, method, path, 0, error);
    throw error;
  }
  noteDebugHeader(res);

  if (!res.ok) {
    let error: ApiError;
    try {
      error = await failure(res, path, opts);
    } catch (e) {
      traceRequest(t0, method, path, res.status, e);
      throw e;
    }
    traceRequest(t0, method, path, res.status, error);
    observe(method, path, opts, error);
    throw error;
  }
  traceRequest(t0, method, path, res.status);
  observe(method, path, opts);
  noteDataState(res, path);

  if (res.status === 204) return undefined as T;
  const text = await res.text();
  if (!text) return undefined as T;
  try {
    return JSON.parse(text) as T;
  } catch {
    throw new ApiError('http', res.status, 'The server returned an invalid JSON response.');
  }
}

/**
 * Sends a request and returns the raw `Response` once the status is OK, so the caller can read
 * the body as a stream (NDJSON progress of bulk operations). Failures before the stream starts
 * are thrown as `ApiError`, exactly like `request` does. Aborting throws a DOMException
 * `AbortError`, also while the body is being read.
 */
export async function requestStream(path: string, opts: RequestOptions & { accept?: string } = {}): Promise<Response> {
  const method = opts.method ?? 'POST';
  const headers: Record<string, string> = { Accept: opts.accept ?? 'application/x-ndjson' };
  const init: RequestInit = { method, headers, credentials: 'same-origin' };
  if (method !== 'GET') headers[CSRF_HEADER] = CSRF_VALUE;
  if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    init.body = JSON.stringify(opts.body);
  }
  if (opts.signal) init.signal = opts.signal;
  if (isClusterPath(path)) headers[TAB_HEADER] = getTabId();
  const t0 = diagOn() ? diagNow() : -1;
  let res: Response;
  try {
    res = await fetch(apiUrl(path, opts.query, opts.base), init);
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') {
      traceRequest(t0, method, path, 0, e);
      throw e;
    }
    const error = new ApiError('network', 0, 'Cannot reach the server.');
    traceRequest(t0, method, path, 0, error);
    throw error;
  }
  noteDebugHeader(res);
  if (!res.ok) {
    let error: ApiError;
    try {
      error = await failure(res, path, { ...opts, method });
    } catch (e) {
      traceRequest(t0, method, path, res.status, e);
      throw e;
    }
    traceRequest(t0, method, path, res.status, error);
    observe(method, path, opts, error);
    throw error;
  }
  traceRequest(t0, method, path, res.status);
  observe(method, path, opts);
  return res;
}

/** What a long read reports while it runs (`application/x-ndjson` lines of type `progress`). */
export interface WorkUpdate {
  /** The phase, for example `Reading segments`. */
  phase: string;
  /** Work done in the phase. */
  done: number;
  /** The work of the phase; `null` when it is one call of unknowable duration (no percentage). */
  total: number | null;
  /** The units behind the numbers, for example `37 of 120 chunks`; empty when there are none. */
  detail: string;
}

function asUpdate(v: unknown): WorkUpdate | undefined {
  if (!isRecord(v) || typeof v['phase'] !== 'string') return undefined;
  const done = typeof v['done'] === 'number' && Number.isFinite(v['done']) ? Math.max(0, v['done']) : 0;
  const total = typeof v['total'] === 'number' && Number.isFinite(v['total']) ? Math.max(0, v['total']) : null;
  return { phase: v['phase'], done: total === null ? done : Math.min(done, total), total, detail: typeof v['detail'] === 'string' ? v['detail'] : '' };
}

/** Splits an NDJSON body into complete lines as the chunks arrive. */
export class LineSplitter {
  private buffer = '';
  push(text: string): string[] {
    this.buffer += text;
    const parts = this.buffer.split('\n');
    this.buffer = parts.pop() ?? '';
    return parts.map((p) => p.trim()).filter((p) => p !== '');
  }
  end(): string[] {
    const rest = this.buffer.trim();
    this.buffer = '';
    return rest === '' ? [] : [rest];
  }
}

/**
 * A GET that streams its progress: the server answers `application/x-ndjson` with lines
 * `{"type":"progress",phase,done,total,detail}` and a last `{"type":"result","result":...}` (or
 * `{"type":"error","status":...,"error":...}`, turned into the same `ApiError` a plain request
 * would have thrown). A server that answers plain JSON (a cached result, an older server) works
 * too: the result is returned and `onProgress` is not called. Aborting stops the read and, with it,
 * the work on the server.
 */
export async function requestWithProgress<T>(
  path: string,
  opts: RequestOptions & { onProgress?: (u: WorkUpdate) => void } = {},
): Promise<T> {
  const res = await requestStream(path, { ...opts, method: 'GET' });
  const type = res.headers.get('content-type') ?? '';
  if (!type.includes('ndjson')) {
    if (res.status === 204) return undefined as T;
    return (await res.json()) as T;
  }
  let result: { value: T } | undefined;
  let failed: { status: number; error: unknown } | undefined;
  const handle = (line: string): void => {
    let ev: unknown;
    try {
      ev = JSON.parse(line);
    } catch {
      return;
    }
    if (!isRecord(ev)) return;
    if (ev['type'] === 'progress') {
      const u = asUpdate(ev);
      if (u) opts.onProgress?.(u);
    } else if (ev['type'] === 'result') {
      result = { value: ev['result'] as T };
    } else if (ev['type'] === 'error') {
      failed = { status: typeof ev['status'] === 'number' ? ev['status'] : 500, error: ev['error'] };
    }
  };
  const lines = new LineSplitter();
  try {
    if (!res.body) {
      lines.push(await res.text()).forEach(handle);
    } else {
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        lines.push(decoder.decode(value, { stream: true })).forEach(handle);
      }
      lines.push(decoder.decode()).forEach(handle);
    }
    lines.end().forEach(handle);
  } catch (e) {
    if (opts.signal?.aborted || (e instanceof DOMException && e.name === 'AbortError')) {
      throw e instanceof DOMException ? e : new DOMException('The request was aborted.', 'AbortError');
    }
    throw new ApiError('network', 0, 'The connection broke while the server was working.');
  }
  if (failed) {
    const body = new Response(JSON.stringify({ error: failed.error }), { status: failed.status });
    const error = await failure(body, path, { ...opts, method: 'GET' });
    // The refusal and sign-in guidance listens to failed requests: an error that arrives inside the stream is one.
    observe('GET', path, opts, error);
    throw error;
  }
  if (!result) throw new ApiError('http', 200, 'The server ended the answer without a result.');
  return result.value;
}

export const api = {
  get: <T>(path: string, query?: RequestOptions['query'], signal?: AbortSignal) =>
    request<T>(path, { query, signal }),
  post: <T>(path: string, body?: unknown, signal?: AbortSignal, noAuthRedirect?: boolean) =>
    request<T>(path, { method: 'POST', body, signal, noAuthRedirect }),
  put: <T>(path: string, body?: unknown, signal?: AbortSignal) =>
    request<T>(path, { method: 'PUT', body, signal }),
  delete: <T>(path: string, signal?: AbortSignal) => request<T>(path, { method: 'DELETE', signal }),
  /** A low-priority background GET (the server may answer 429 with Retry-After when it is busy). */
  prefetch: <T>(path: string, query?: RequestOptions['query'], signal?: AbortSignal) =>
    request<T>(path, { query, signal, headers: { 'X-Aperio-Prefetch': '1' } }),
};

/** Response of GET api/healthz. Extra fields are allowed so the backend can evolve. */
export interface Health {
  status: string;
  version?: string;
}

export const getHealth = (signal?: AbortSignal) => api.get<Health>('api/healthz', undefined, signal);
