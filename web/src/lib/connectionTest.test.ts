import { describe, expect, it } from 'vitest';
import type { ConnectionTestResponse } from '../api-types/ConnectionTestResponse';
import type { ProbeStage } from '../api-types/ProbeStage';
import type { ProbeStageId } from '../api-types/ProbeStageId';
import type { ProbeStatus } from '../api-types/ProbeStatus';
import { STAGE_HELP, STAGE_LABEL, STAGE_ORDER, STATUS_LABEL, STATUS_MARK, firstFailure, msText, stageText, summaryText } from './connectionTest';

function stage(id: ProbeStageId, status: ProbeStatus, code: string, params: Array<[string, string]> = []): ProbeStage {
  return { stage: id, status, ms: 5, code, params: params.map(([name, value]) => ({ name, value })) };
}

function result(stages: ProbeStage[], over: Partial<ConnectionTestResponse> = {}): ConnectionTestResponse {
  return { stages, ok: stages.every((s) => s.status !== 'failed'), total_ms: 40, insecure: false, with_credentials: true, ...over };
}

describe('the wording of the connection test', () => {
  it('has a label, a help, and an order for every stage', () => {
    expect(STAGE_ORDER).toEqual(['dns', 'tcp', 'tls', 'http', 'auth', 'identity', 'health']);
    for (const id of STAGE_ORDER) {
      expect(STAGE_LABEL[id].length).toBeGreaterThan(1);
      expect(STAGE_HELP[id].length).toBeGreaterThan(20);
    }
    for (const s of ['ok', 'warn', 'failed', 'skipped'] as ProbeStatus[]) {
      expect(STATUS_LABEL[s]).toBeTruthy();
      expect(STATUS_MARK[s]).toBeTruthy();
    }
  });

  it('words an outcome with its facts', () => {
    expect(stageText(stage('dns', 'ok', 'dns_ok', [['addresses', '2']]))).toContain('2 addresses');
    expect(stageText(stage('dns', 'ok', 'dns_ok', [['addresses', '1']]))).toContain('1 address)');
    expect(stageText(stage('identity', 'ok', 'identity_ok', [['version', '9.3.4'], ['cluster_name', 'prod']]))).toBe('Elasticsearch 9.3.4, cluster prod.');
    expect(stageText(stage('identity', 'warn', 'identity_version', [['version', '7.17.0'], ['cluster_name', 'old']]))).toContain('8 and 9 only');
    expect(stageText(stage('health', 'ok', 'health_ok', [['status', 'yellow']]))).toContain('yellow');
    expect(stageText(stage('tls', 'warn', 'tls_unchecked'))).toContain('NOT checked');
    expect(stageText(stage('tls', 'ok', 'tls_ok', [['client_cert', 'true']]))).toContain('A client certificate was presented');
    expect(stageText(stage('tls', 'ok', 'tls_ok'))).not.toContain('client certificate');
  });

  it('shows the code itself for an outcome it has no wording for', () => {
    expect(stageText(stage('http', 'failed', 'brand_new_code'))).toBe('brand_new_code');
  });

  it('finds the first failure and says it in the summary', () => {
    const r = result([stage('dns', 'ok', 'dns_ok'), stage('tcp', 'failed', 'tcp_failed'), stage('tls', 'skipped', 'not_reached')]);
    expect(firstFailure(r)?.stage).toBe('tcp');
    expect(summaryText(r)).toContain('Connection');
  });

  it('summarizes a cluster that asks for credentials, a warning, and a clean run', () => {
    const asks = result([stage('http', 'ok', 'http_ok'), stage('auth', 'warn', 'needs_credentials')], { with_credentials: false });
    expect(firstFailure(asks)).toBeNull();
    expect(summaryText(asks)).toContain('asks for credentials');
    expect(summaryText(result([stage('tls', 'warn', 'tls_unchecked')]))).toContain('worth a look');
    expect(summaryText(result([stage('dns', 'ok', 'dns_ok')]))).toBe('Everything works.');
  });

  it('formats milliseconds', () => {
    expect(msText(0)).toBe('');
    expect(msText(12)).toBe('12 ms');
    expect(msText(1500)).toBe('1.5 s');
  });
});
