/**
 * Wording of the connection test (ARCHITECTURE 5.42): the label of each stage and what each
 * outcome code of `crates/ap-es/src/connprobe.rs` says in a line. The server decides WHAT happened
 * (a stage, a status, a code, a few facts); this file only words it. `connectionTest.test.ts` and
 * the Rust test `every_stage_code_has_wording` keep the two lists in step. Pure and DOM free.
 */
import type { ConnectionTestResponse } from '../api-types/ConnectionTestResponse';
import type { ProbeStage } from '../api-types/ProbeStage';
import type { ProbeStageId } from '../api-types/ProbeStageId';
import type { ProbeStatus } from '../api-types/ProbeStatus';
import { EM_DASH } from './format';

export const STAGE_ORDER: readonly ProbeStageId[] = ['dns', 'tcp', 'tls', 'http', 'auth', 'identity', 'health'];

export const STAGE_LABEL: Record<ProbeStageId, string> = {
  dns: 'Host name',
  tcp: 'Connection',
  tls: 'TLS',
  http: 'HTTP',
  auth: 'Account',
  identity: 'Elasticsearch',
  health: 'Read',
};

/** What each stage checks, for the Hint next to its label. */
export const STAGE_HELP: Record<ProbeStageId, string> = {
  dns: 'The host name of the address resolves to an IP address on the machine that runs Aperio.',
  tcp: 'A TCP connection opens to that address and port from the machine that runs Aperio.',
  tls: 'The TLS handshake succeeds and the server certificate is accepted (https only).',
  http: 'Something answers HTTP the way a web server does, not with a proxy error page or a redirect.',
  auth: 'The cluster accepts the account you typed, or answers without credentials.',
  identity: 'GET / answers as Elasticsearch does, and its version is 8.x or 9.x.',
  health: 'A minimal read works: GET _cluster/health with filter_path=status,cluster_name.',
};

export const STATUS_LABEL: Record<ProbeStatus, string> = {
  ok: 'OK',
  warn: 'Check',
  failed: 'Failed',
  skipped: 'Not run',
};

function p(s: ProbeStage, name: string): string {
  return s.params.find((x) => x.name === name)?.value ?? EM_DASH;
}

type Text = string | ((s: ProbeStage) => string);

/** Appended to the TLS line when the server presented its client certificate (mutual TLS). */
function clientCertNote(s: ProbeStage): string {
  return s.params.some((x) => x.name === 'client_cert' && x.value === 'true') ? ' A client certificate was presented.' : '';
}

const ENTRIES: Record<string, Text | { text: Text }> = {
  dns_ok: { text: (s) => `The host name resolves (${p(s, 'addresses')} ${p(s, 'addresses') === '1' ? 'address' : 'addresses'}).` },
  dns_ip_literal: { text: 'The address is an IP address: no name lookup is needed.' },
  dns_failed: { text: 'The host name does not resolve.' },
  tcp_ok: { text: 'A connection opens.' },
  tcp_failed: { text: 'No connection could be opened.' },
  tls_ok: { text: (s) => `The TLS handshake succeeded and the certificate is trusted.${clientCertNote(s)}` },
  tls_unchecked: { text: (s) => `Connected over TLS, but the certificate was NOT checked (verification is switched off).${clientCertNote(s)}` },
  tls_not_used: { text: 'The address is http://, so there is no TLS. Credentials would travel unencrypted.' },
  tls_failed: { text: 'The TLS handshake or the first answer did not succeed.' },
  http_ok: { text: (s) => `The server answers HTTP (status ${p(s, 'status')}).` },
  http_failed: { text: 'Something answers, or closes the connection, but not as Elasticsearch does.' },
  auth_ok: { text: 'The cluster accepted the account.' },
  auth_open: { text: 'The cluster answered without credentials: security is off, or anonymous access is allowed.' },
  auth_failed: { text: 'The cluster did not accept the account.' },
  front_refused: { text: (s) => `Something in front of the cluster answered HTTP ${p(s, 'status')} itself, not Elasticsearch, so the account was not tested.` },
  auth_unknown: { text: 'Not tested: the answer was not an Elasticsearch login answer.' },
  needs_credentials: { text: 'The cluster asks for credentials (HTTP 401). It is reachable; type an account to test the rest.' },
  identity_ok: { text: (s) => `Elasticsearch ${p(s, 'version')}, cluster ${p(s, 'cluster_name')}.` },
  identity_version: { text: (s) => `Elasticsearch ${p(s, 'version')}, cluster ${p(s, 'cluster_name')}. Aperio supports versions 8 and 9 only.` },
  identity_opensearch: { text: (s) => `This is OpenSearch ${p(s, 'version')}, which Aperio does not support (Elasticsearch 8 and 9 only).` },
  identity_failed: { text: 'GET / did not answer as Elasticsearch does.' },
  health_ok: { text: (s) => `The read works: cluster status ${p(s, 'status')}.` },
  health_red: { text: 'The read works, but the cluster status is red.' },
  health_failed: { text: 'The minimal read failed.' },
  not_reached: { text: 'Not run: an earlier stage failed.' },
  out_of_time: { text: 'Not run: the test reached its time limit.' },
};

/** The line for a stage. */
export function stageText(s: ProbeStage): string {
  const e = ENTRIES[s.code];
  if (e === undefined) return s.code;
  const t = typeof e === 'object' ? e.text : e;
  return typeof t === 'function' ? t(s) : t;
}

/** The stage that failed first, or null. */
export function firstFailure(r: ConnectionTestResponse): ProbeStage | null {
  return r.stages.find((s) => s.status === 'failed') ?? null;
}

/** One sentence for the result as a whole. */
export function summaryText(r: ConnectionTestResponse): string {
  const bad = firstFailure(r);
  if (bad) return `It fails at "${STAGE_LABEL[bad.stage]}".`;
  if (!r.with_credentials && r.stages.some((s) => s.code === 'needs_credentials')) {
    return 'The cluster is reachable and asks for credentials. Type an account to test the rest.';
  }
  if (r.stages.some((s) => s.status === 'warn')) return 'It works, with something worth a look.';
  return 'Everything works.';
}

/** Milliseconds as a short text; empty for a stage that did not run. */
export function msText(ms: number): string {
  if (ms <= 0) return '';
  return ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`;
}

/** The glyph of a status (the word is always there too: never color alone). */
export const STATUS_MARK: Record<ProbeStatus, string> = {
  ok: '✓',
  warn: '!',
  failed: '✗',
  skipped: '–',
};
