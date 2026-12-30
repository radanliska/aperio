import { describe, expect, it } from 'vitest';
import { DIAGNOSTICS_HASH, clusterHash, loginHash, parseHash, safeNext } from './route';

describe('route', () => {
  it('parses the known routes', () => {
    expect(parseHash('')).toEqual({ name: 'connect' });
    expect(parseHash('#/connect')).toEqual({ name: 'connect' });
    expect(parseHash('#/login')).toEqual({ name: 'login', next: undefined });
    expect(parseHash('#/c/prod/indices')).toEqual({ name: 'cluster', cluster: 'prod', tab: 'indices' });
    expect(parseHash('#/c/prod')).toEqual({ name: 'cluster', cluster: 'prod', tab: '' });
    expect(parseHash('#/nope')).toEqual({ name: 'notfound', hash: '#/nope' });
  });

  it('parses the diagnostics route', () => {
    expect(parseHash('#/diagnostics')).toEqual({ name: 'diagnostics' });
    expect(parseHash('#/diagnostics/x')).toEqual({ name: 'notfound', hash: '#/diagnostics/x' });
    expect(parseHash(DIAGNOSTICS_HASH)).toEqual({ name: 'diagnostics' });
    expect(parseHash(clusterHash('prod', 'diagnostics'))).toEqual({ name: 'cluster', cluster: 'prod', tab: 'diagnostics' });
  });

  it('parses detail routes with an argument and round-trips awkward names', () => {
    expect(parseHash('#/c/prod/index/logs-1')).toEqual({ name: 'cluster', cluster: 'prod', tab: 'index', arg: 'logs-1' });
    expect(parseHash('#/c/prod/node/es%2Fhot')).toEqual({ name: 'cluster', cluster: 'prod', tab: 'node', arg: 'es/hot' });
    expect(parseHash('#/c/prod/index/a/b/c/d')).toEqual({ name: 'notfound', hash: '#/c/prod/index/a/b/c/d' });
    expect(clusterHash('prod', 'index', '.kibana_1')).toBe('#/c/prod/index/.kibana_1');
    expect(parseHash(clusterHash('p', 'node', 'a b%c'))).toMatchObject({ tab: 'node', arg: 'a b%c' });
  });

  it('parses a section of a detail route', () => {
    expect(parseHash('#/c/prod/node/es-1/shards')).toEqual({ name: 'cluster', cluster: 'prod', tab: 'node', arg: 'es-1', sub: 'shards' });
    expect(clusterHash('prod', 'node', 'es 1', 'shards')).toBe('#/c/prod/node/es%201/shards');
    expect(parseHash(clusterHash('prod', 'node', 'a/b', 'shards'))).toMatchObject({ arg: 'a/b', sub: 'shards' });
    expect(parseHash('#/c/prod/node/es-1')).not.toHaveProperty('sub');
  });

  it('round-trips cluster ids with special characters', () => {
    const h = clusterHash('m.abc-_DEF', 'nodes');
    expect(h).toBe('#/c/m.abc-_DEF/nodes');
    expect(parseHash(clusterHash('a b/c', 'x'))).toEqual({ name: 'cluster', cluster: 'a b/c', tab: 'x' });
  });

  it('carries a list filter in the query part of the route', () => {
    expect(clusterHash('prod', 'datastreams', undefined, undefined, 'logs-app-*')).toBe('#/c/prod/datastreams?q=logs-app-*');
    expect(parseHash('#/c/prod/datastreams?q=logs-app-*')).toEqual({ name: 'cluster', cluster: 'prod', tab: 'datastreams', q: 'logs-app-*' });
    expect(parseHash(clusterHash('p', 'datastreams', undefined, undefined, 'a b&c=d'))).toMatchObject({ tab: 'datastreams', q: 'a b&c=d' });
    expect(parseHash('#/c/prod/datastreams?q=')).not.toHaveProperty('q');
    expect(parseHash('#/c/prod/datastreams')).not.toHaveProperty('q');
    expect(parseHash('#/c/prod/datastreams/logs-1?q=x')).toMatchObject({ arg: 'logs-1', q: 'x' });
  });

  it('reads the error code a single sign-on attempt came back with', () => {
    expect(parseHash('#/login?error=not_in_allowed_groups')).toEqual({
      name: 'login',
      next: undefined,
      error: 'not_in_allowed_groups',
    });
    expect(parseHash('#/login?error=state_mismatch&next=%23%2Fconnect')).toEqual({
      name: 'login',
      next: '#/connect',
      error: 'state_mismatch',
    });
    // Anything that is not shaped like a code is dropped, never shown.
    for (const bad of ['<script>', 'a b', 'UPPER', '', 'x'.repeat(41), '../etc']) {
      expect(parseHash(`#/login?error=${encodeURIComponent(bad)}`)).toEqual({ name: 'login', next: undefined });
    }
  });

  it('carries and sanitizes the return target of login', () => {
    const h = loginHash('#/c/prod/indices');
    expect(parseHash(h)).toEqual({ name: 'login', next: '#/c/prod/indices' });
    expect(safeNext('https://evil.example')).toBeUndefined();
    expect(safeNext('#/login')).toBeUndefined();
    expect(loginHash('javascript:alert(1)')).toBe('#/login');
  });
});
