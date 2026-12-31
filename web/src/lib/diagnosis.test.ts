import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DiagnosisCause } from '../api-types/DiagnosisCause';
import type { Uncertainty } from '../api-types/Uncertainty';
import { DIAGNOSIS_CODES, DIAGNOSIS_LEVEL_HELP, DIAGNOSIS_LEVEL_HINT, causeText, fixText } from './diagnosis';
import { ApiError, parseErrorBody, request, setRequestObserver } from './api';

function cause(code: string, params: Array<[string, string]> = [], over: Partial<DiagnosisCause> = {}): DiagnosisCause {
  return { code, uncertainty: 'U1', params: params.map(([name, value]) => ({ name, value })), ...over };
}

describe('the wording of the connection doctor', () => {
  it('words every code with a cause and a fix', () => {
    expect(DIAGNOSIS_CODES.length).toBeGreaterThanOrEqual(28);
    for (const code of DIAGNOSIS_CODES) {
      const c = cause(code, [
        ['status', '503'],
        ['body', 'html'],
        ['privilege', 'monitor'],
        ['action', 'cluster:monitor/main'],
      ]);
      expect(causeText(c).length, `${code} cause`).toBeGreaterThan(10);
      expect(fixText(c).length, `${code} fix`).toBeGreaterThan(10);
      // US English, no leftover template.
      expect(causeText(c) + fixText(c), code).not.toMatch(/undefined|\[object|\{\w+\}/);
    }
  });

  it('keeps a code the catalog has no wording for as the unknown text', () => {
    const c = cause('a_code_from_the_future');
    expect(causeText(c)).toBe(causeText(cause('unknown')));
    expect(causeText(c)).toContain('No specific diagnosis');
  });

  it('puts the facts of the failure into the text', () => {
    expect(causeText(cause('gateway_unavailable', [['body', 'html']]))).toContain('an HTML page');
    expect(causeText(cause('gateway_bad', [['body', 'empty']]))).toContain('an empty body');
    expect(causeText(cause('redirect', [['status', '302']]))).toContain('302');
    expect(fixText(cause('forbidden_privilege', [['privilege', 'monitor, manage'], ['action', 'cluster:monitor/main']]))).toContain('monitor, manage');
    expect(fixText(cause('forbidden_privilege'))).toContain('privilege that Elasticsearch names');
  });

  it('words the three client certificate failures apart', () => {
    for (const code of ['client_cert_required', 'client_cert_rejected', 'client_cert_expired']) {
      expect(DIAGNOSIS_CODES, code).toContain(code);
    }
    expect(causeText(cause('client_cert_required'))).toContain('requires a client certificate');
    expect(fixText(cause('client_cert_required'))).toContain('client_cert_file');
    expect(causeText(cause('client_cert_rejected'))).toContain('refused the client certificate');
    expect(causeText(cause('client_cert_expired'))).toContain('expired');
    expect(causeText(cause('client_cert_expired', [['not_after', '2026-01-02 03:04:05 UTC']]))).toContain('2026-01-02 03:04:05 UTC');
    expect(DIAGNOSIS_CODES).toContain('client_cert_not_yet_valid');
    expect(causeText(cause('client_cert_not_yet_valid', [['not_before', '2099-01-01 00:00:00 UTC']]))).toContain('2099-01-01 00:00:00 UTC');
  });

  it('says whether the administrator allows skipping the certificate check', () => {
    const allowed = fixText(cause('tls_untrusted', [['insecure_allowed', 'true']]));
    const forbidden = fixText(cause('tls_untrusted', [['insecure_allowed', 'false']]));
    expect(allowed).toContain('Do not verify');
    expect(forbidden).not.toContain('Do not verify');
    expect(forbidden).toContain('CA bundle');
  });

  it('describes all five levels, and the hint names them all', () => {
    for (const level of ['U1', 'U2', 'U3', 'U4', 'U5'] as Uncertainty[]) {
      expect(DIAGNOSIS_LEVEL_HELP[level].length).toBeGreaterThan(20);
      expect(DIAGNOSIS_LEVEL_HINT).toContain(level);
    }
    expect(DIAGNOSIS_LEVEL_HELP.U5).toContain('no specific diagnosis');
  });
});

describe('the diagnosis in an error body', () => {
  const body = {
    error: {
      kind: 'unavailable',
      message: 'connection failed',
      diagnosis: {
        primary: { code: 'refused', uncertainty: 'U1', params: [] },
        also_possible: [
          { code: 'refused_bind', uncertainty: 'U4', params: [{ name: 'k', value: 'v' }] },
          { nonsense: true },
        ],
      },
    },
  };

  it('is parsed, and a malformed part is dropped', () => {
    const parsed = parseErrorBody(JSON.stringify(body));
    expect(parsed?.diagnosis?.primary.code).toBe('refused');
    expect(parsed?.diagnosis?.also_possible.map((c) => c.code)).toEqual(['refused_bind']);
    expect(parsed?.diagnosis?.also_possible[0]?.params).toEqual([{ name: 'k', value: 'v' }]);
  });

  it('is absent when the body has none or a broken one', () => {
    expect(parseErrorBody(JSON.stringify({ error: { message: 'x' } }))?.diagnosis).toBeUndefined();
    expect(parseErrorBody(JSON.stringify({ error: { message: 'x', diagnosis: { primary: 3 } } }))?.diagnosis).toBeUndefined();
  });

  it('reaches the ApiError', () => {
    const err = new ApiError('http', 503, 'x', undefined, { diagnosis: parseErrorBody(JSON.stringify(body))?.diagnosis });
    expect(err.diagnosis?.primary.code).toBe('refused');
    expect(new ApiError('http', 500, 'x').diagnosis).toBeUndefined();
  });
});

describe('the connection test request', () => {
  afterEach(() => {
    setRequestObserver(undefined);
    vi.unstubAllGlobals();
  });

  it('is never shown to the request observer, because its body holds a password', async () => {
    const seen: string[] = [];
    setRequestObserver((e) => seen.push(JSON.stringify(e)));
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{"stages":[],"ok":true}', { status: 200, headers: { 'content-type': 'application/json' } })));
    await request('api/connection-test', { method: 'POST', body: { url: 'http://h:9200', username: 'u', password: 'secret-pw' }, base: 'http://h/' });
    await request('api/healthz', { base: 'http://h/' });
    expect(seen.join('')).not.toContain('secret-pw');
    expect(seen.some((e) => e.includes('healthz'))).toBe(true);
  });
});
