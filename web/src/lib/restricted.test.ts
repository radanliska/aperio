import { describe, expect, it } from 'vitest';
import type { Limits } from '../api-types/Limits';
import { isDerived, isLimited, nodesView, refusalOf, refusedSources, sourceLine, stripGaps } from './restricted';

const refused = (source: string, status = 403) => ({ source, path: `/_cat/${source}`, status, message: 'unauthorized' });

describe('restricted', () => {
  it('knows when nothing is restricted', () => {
    expect(isLimited(undefined)).toBe(false);
    expect(isLimited(null)).toBe(false);
    expect(isLimited({})).toBe(false);
    expect(isLimited({ scope: 'visible indices' })).toBe(true);
    expect(isLimited({ derived: ['health'] })).toBe(true);
    expect(isLimited({ unavailable: [refused('nodes')] })).toBe(true);
  });

  it('collects the refused sources and ignores unknown ones', () => {
    const limits: Limits = { unavailable: [refused('nodes'), refused('mystery')] };
    expect([...refusedSources(limits)]).toEqual(['nodes']);
    expect(refusalOf(limits, 'nodes')?.status).toBe(403);
    expect(refusalOf(limits, 'health')).toBeUndefined();
  });

  it('describes a refusal with its label, path and status', () => {
    expect(sourceLine(refused('nodes', 401))).toBe('Node list (/_cat/nodes, 401)');
    expect(sourceLine(refused('mystery'))).toBe('mystery (/_cat/mystery, 403)');
  });

  it('tells names from the shard list from no nodes at all', () => {
    expect(nodesView(undefined)).toEqual({ kind: 'full' });
    expect(nodesView({ unavailable: [refused('nodes')], derived: ['nodes'] })).toEqual({ kind: 'names' });
    const none = nodesView({ unavailable: [refused('nodes'), refused('shards')] });
    expect(none.kind).toBe('none');
    expect(isDerived({ derived: ['health'] }, 'health')).toBe(true);
    expect(isDerived({ derived: ['health'] }, 'nodes')).toBe(false);
  });

  it('marks the figures of a refused source as gaps, but not derived nodes', () => {
    expect(stripGaps(undefined)).toEqual({ indices: false, shards: false, nodes: false });
    expect(stripGaps({ unavailable: [refused('indices')] })).toEqual({ indices: true, shards: false, nodes: false });
    expect(stripGaps({ unavailable: [refused('nodes')], derived: ['nodes'] }).nodes).toBe(false);
    expect(stripGaps({ unavailable: [refused('nodes')] }).nodes).toBe(true);
    expect(stripGaps({ unavailable: [refused('shards')] }).shards).toBe(true);
  });
});
