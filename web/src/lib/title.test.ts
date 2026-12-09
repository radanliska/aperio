import { describe, expect, it } from 'vitest';
import { windowTitle } from './title';

describe('windowTitle', () => {
  it('adds the cluster name on cluster routes', () => {
    expect(windowTitle({ route: 'cluster', clusterName: 'prod', namesVisible: true })).toBe('Aperio · prod');
  });
  it('is plain elsewhere', () => {
    for (const route of ['connect', 'login', 'diagnostics', 'notfound'])
      expect(windowTitle({ route, clusterName: 'prod', namesVisible: true })).toBe('Aperio');
  });
  it('hides the name when names are not visible or unknown', () => {
    expect(windowTitle({ route: 'cluster', clusterName: 'prod', namesVisible: false })).toBe('Aperio');
    expect(windowTitle({ route: 'cluster', clusterName: undefined, namesVisible: true })).toBe('Aperio');
    expect(windowTitle({ route: 'cluster', clusterName: ' ', namesVisible: true })).toBe('Aperio');
  });
});
