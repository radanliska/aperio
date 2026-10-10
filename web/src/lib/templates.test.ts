import { describe, expect, it } from 'vitest';
import {
  checkBody,
  cloneName,
  componentLinks,
  countFields,
  countSettings,
  esRequest,
  hiddenCount,
  nextTemplateSort,
  starterBody,
  summarizeBody,
  templateNameProblem,
  templateParams,
  templatePath,
} from './templates';

describe('list queries', () => {
  it('leaves out an empty sort and filter', () => {
    expect(templateParams({ sort: '', dir: 'desc', q: '  ' }, 0, 200)).toEqual({
      offset: 0,
      limit: 200,
      sort: undefined,
      dir: undefined,
      q: undefined,
    });
    expect(templateParams({ sort: 'priority', dir: 'desc', q: ' logs ' }, 200, 50)).toEqual({
      offset: 200,
      limit: 50,
      sort: 'priority',
      dir: 'desc',
      q: 'logs',
    });
  });

  it('flips the direction on the same column and starts ascending on a new one', () => {
    expect(nextTemplateSort({ sort: '', dir: 'asc' }, 'name')).toEqual({ sort: 'name', dir: 'asc' });
    expect(nextTemplateSort({ sort: 'name', dir: 'asc' }, 'name')).toEqual({ sort: 'name', dir: 'desc' });
    expect(nextTemplateSort({ sort: 'name', dir: 'desc' }, 'priority')).toEqual({ sort: 'priority', dir: 'asc' });
  });
});

describe('template names', () => {
  it('accepts plain names', () => {
    for (const n of ['a', 'logs-template', 'My_Template.v2', '.hidden', 'a:b']) expect(templateNameProblem(n)).toBeNull();
  });
  it('names the problem', () => {
    expect(templateNameProblem('')).toBe('empty');
    expect(templateNameProblem('a'.repeat(256))).toBe('too_long');
    expect(templateNameProblem('..')).toBe('dot');
    for (const n of ['_x', '-x', '+x']) expect(templateNameProblem(n)).toBe('leading');
    for (const n of ['a b', 'a,b', 'a/b', 'a\\b', 'a*b', 'a?b', 'a"b', 'a<b', 'a>b', 'a|b', 'a#b', 'a\nb']) {
      expect(templateNameProblem(n)).toBe('chars');
    }
  });
});

describe('clone naming', () => {
  it('appends -copy and avoids names that are taken', () => {
    expect(cloneName('logs')).toBe('logs-copy');
    expect(cloneName('logs', new Set(['logs-copy']))).toBe('logs-copy-2');
    expect(cloneName('logs', new Set(['logs-copy', 'logs-copy-2']))).toBe('logs-copy-3');
  });
});

describe('starter bodies', () => {
  it('are valid objects of the right shape', () => {
    const c = checkBody(starterBody('composable'));
    expect(c.ok && Array.isArray(c.body['index_patterns'])).toBe(true);
    const d = checkBody(starterBody('datastream'));
    expect(d.ok && d.body['data_stream']).toEqual({});
    const k = checkBody(starterBody('component'));
    expect(k.ok && k.body['index_patterns']).toBeUndefined();
    expect(k.ok && k.body['template']).toBeTruthy();
  });
});

describe('checkBody', () => {
  it('needs a JSON object', () => {
    expect(checkBody('{').ok).toBe(false);
    expect(checkBody('[1]')).toEqual({ ok: false, problem: 'not_object' });
    expect(checkBody('"x"')).toEqual({ ok: false, problem: 'not_object' });
    expect(checkBody('null')).toEqual({ ok: false, problem: 'not_object' });
    expect(checkBody('{"a":1}')).toEqual({ ok: true, body: { a: 1 } });
    expect(checkBody('')).toEqual({ ok: false, problem: 'invalid_json' });
  });
});

describe('the structured summary', () => {
  it('counts settings leaves in nested and flat form', () => {
    expect(countSettings({ index: { number_of_shards: 1, lifecycle: { name: 'p' } } })).toBe(2);
    expect(countSettings({ 'index.number_of_shards': 1, 'index.refresh_interval': '1s' })).toBe(2);
    expect(countSettings(undefined)).toBe(0);
    expect(countSettings({})).toBe(0);
  });

  it('counts mapped fields with sub-fields and nested objects', () => {
    const mappings = {
      properties: {
        '@timestamp': { type: 'date' },
        message: { type: 'text', fields: { raw: { type: 'keyword' } } },
        user: { properties: { name: { type: 'keyword' }, id: { type: 'long' } } },
      },
    };
    expect(countFields(mappings)).toBe(6);
    expect(countFields({})).toBe(0);
    expect(countFields(null)).toBe(0);
  });

  it('summarizes a composable body', () => {
    const s = summarizeBody('composable', {
      index_patterns: ['logs-*', 'logs2-*'],
      priority: 200,
      composed_of: ['a', 'b'],
      data_stream: {},
      version: 3,
      allow_auto_create: true,
      template: {
        settings: { index: { number_of_shards: 1 } },
        mappings: { properties: { a: { type: 'keyword' } } },
        aliases: { z: {}, y: {} },
      },
      _meta: { owner: 'x' },
    });
    expect(s).toEqual({
      patterns: ['logs-*', 'logs2-*'],
      priority: 200,
      order: null,
      composedOf: ['a', 'b'],
      dataStream: true,
      version: 3,
      allowAutoCreate: true,
      settingsCount: 1,
      fieldCount: 1,
      aliases: ['y', 'z'],
      meta: { owner: 'x' },
    });
  });

  it('copes with a body that has nothing', () => {
    const s = summarizeBody('composable', {});
    expect(s.patterns).toEqual([]);
    expect(s.dataStream).toBe(false);
    expect(s.meta).toBeNull();
    expect(s.priority).toBeNull();
  });

  it('reads a component and a legacy body', () => {
    const c = summarizeBody('component', { template: { settings: { index: { codec: 'x' } } }, version: 2 });
    expect(c.dataStream).toBeNull();
    expect(c.settingsCount).toBe(1);
    expect(c.version).toBe(2);
    const l = summarizeBody('legacy', {
      order: 5,
      index_patterns: ['old-*'],
      settings: { index: { number_of_replicas: 0 } },
      mappings: { properties: { m: { type: 'text' } } },
      aliases: { al: {} },
    });
    expect(l.order).toBe(5);
    expect(l.settingsCount).toBe(1);
    expect(l.fieldCount).toBe(1);
    expect(l.aliases).toEqual(['al']);
  });
});

describe('requests', () => {
  it('shows the Elasticsearch request of a write', () => {
    expect(esRequest('PUT', 'composable', 'logs', true)).toBe('PUT /_index_template/logs?create=true');
    expect(esRequest('PUT', 'component', 'a b', false)).toBe('PUT /_component_template/a%20b');
    expect(esRequest('DELETE', 'component', 'c', true)).toBe('DELETE /_component_template/c');
  });
  it('builds the API path', () => {
    expect(templatePath('api/c/x', 'composable', 'a/b')).toBe('api/c/x/templates/composable/a%2Fb');
  });
});

describe('component names and used-by', () => {
  it('lists the components of a body', () => {
    expect(componentLinks({ composed_of: ['a', 3, 'b'] })).toEqual(['a', 'b']);
    expect(componentLinks({})).toEqual([]);
  });
  it('counts the used-by names that a row does not list', () => {
    expect(hiddenCount(['a', 'b'], 2)).toBe(0);
    expect(hiddenCount(['a', 'b'], 25)).toBe(23);
  });
});
