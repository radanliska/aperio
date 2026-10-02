import { describe, expect, it } from 'vitest';
import { validateValue } from './settingscat';
import {
  applyDefinition,
  applyMappingTemplate,
  applyPreview,
  bodyToForm,
  canReview,
  checkJson,
  countProblem,
  emptyForm,
  forbiddenChars,
  formProblems,
  formToBody,
  formToJson,
  indexSettingEntry,
  isReadOnlySetting,
  jsonToForm,
  MAPPING_TEMPLATES,
  nameProblems,
  newAlias,
  newRow,
  previewHasContent,
  requestPreview,
  sentBody,
  stripReadOnly,
  type CreateForm,
} from './createindex';

const problems = (f: CreateForm) => formProblems(f, validateValue);
const fit = (text: string) => {
  const r = jsonToForm(text, 'idx');
  if (!r.ok) throw new Error(JSON.stringify(r.reasons));
  return r.form;
};

describe('nameProblems', () => {
  it('accepts plain names', () => {
    for (const n of ['a', 'logs-2026.11.05', 'my_index', 'ünï']) expect(nameProblems(n)).toEqual([]);
    expect(nameProblems('a'.repeat(255))).toEqual([]);
  });
  it('names every rule that is broken', () => {
    expect(nameProblems('')).toEqual(['empty']);
    expect(nameProblems('a'.repeat(256))).toEqual(['too_long']);
    expect(nameProblems('é'.repeat(128))).toEqual(['too_long']);
    expect(nameProblems('.')).toEqual(['dot']);
    expect(nameProblems('..')).toEqual(['dot']);
    expect(nameProblems('_x')).toEqual(['leading']);
    expect(nameProblems('-x')).toEqual(['leading']);
    expect(nameProblems('+x')).toEqual(['leading']);
    expect(nameProblems('Upper')).toEqual(['uppercase']);
    expect(nameProblems('a*')).toEqual(['wildcard']);
    expect(nameProblems('_Ab c')).toEqual(['leading', 'uppercase', 'chars']);
    for (const ch of ['\\', '/', '?', '"', '<', '>', '|', ' ', ',', '#', ':']) expect(nameProblems(`a${ch}b`)).toEqual(['chars']);
  });
  it('lists the characters that are refused', () => {
    expect(forbiddenChars('a b/c b')).toEqual(['space', '/']);
  });
});

describe('countProblem', () => {
  it('treats empty as not set', () => {
    expect(countProblem('', 1, 10)).toBeNull();
    expect(countProblem(' 3 ', 1, 10)).toBeNull();
    expect(countProblem('x', 1, 10)).toBe('not_integer');
    expect(countProblem('1.5', 1, 10)).toBe('not_integer');
    expect(countProblem('0', 1, 10)).toBe('too_low');
    expect(countProblem('0', 0, 10)).toBeNull();
    expect(countProblem('11', 1, 10)).toBe('too_high');
  });
});

describe('read-only keys', () => {
  it('knows the keys that cannot be copied', () => {
    for (const k of ['index.uuid', 'index.creation_date', 'index.provided_name', 'index.version.created', 'index.version.upgraded', 'index.resize.source.name', 'index.routing.allocation.initial_recovery._id', 'uuid']) {
      expect(isReadOnlySetting(k), k).toBe(true);
    }
    for (const k of ['index.number_of_shards', 'index.refresh_interval', 'index.routing.allocation.include._tier_preference']) {
      expect(isReadOnlySetting(k), k).toBe(false);
    }
  });
  it('splits settings', () => {
    const { kept, removed } = stripReadOnly({ 'index.uuid': 'u', 'index.codec': 'default', 'index.resize.source.uuid': 'x' });
    expect(kept).toEqual({ 'index.codec': 'default' });
    expect(removed).toEqual(['index.uuid', 'index.resize.source.uuid']);
  });
});

describe('form to body', () => {
  it('is empty for an empty form', () => {
    expect(formToBody(emptyForm())).toEqual({});
    expect(formToJson(emptyForm())).toBe('{}');
  });
  it('builds typed settings, mappings, and aliases', () => {
    const f = emptyForm();
    f.shards = '3';
    f.replicas = '0';
    f.settings = [newRow('index.refresh_interval', '5s'), newRow('index.hidden', 'true'), newRow('index.max_result_window', '20000'), newRow('index.custom.thing', '7'), newRow('', '')];
    f.mappings = '{"properties": {"a": {"type": "keyword"}}}';
    const a = newAlias();
    Object.assign(a, { name: 'al', filter: '{"term": {"a": "b"}}', indexRouting: 'r', writeIndex: true, hidden: true });
    f.aliases = [a, newAlias()];
    expect(formToBody(f)).toEqual({
      settings: {
        'index.number_of_shards': 3,
        'index.number_of_replicas': 0,
        'index.refresh_interval': '5s',
        'index.hidden': true,
        'index.max_result_window': 20000,
        'index.custom.thing': '7',
      },
      mappings: { properties: { a: { type: 'keyword' } } },
      aliases: { al: { filter: { term: { a: 'b' } }, index_routing: 'r', is_write_index: true, is_hidden: true } },
    });
  });
  it('leaves out a mapping that is not an object and keeps extra keys out of what is sent', () => {
    const f = fit('{"mappings": {"a": 1}, "other": {"x": 1}}');
    expect(formToBody(f)['other']).toEqual({ x: 1 });
    expect(sentBody(f)).toEqual({ mappings: { a: 1 } });
    const r = requestPreview(' my index ', f);
    expect(r.method).toBe('PUT');
    expect(r.path).toBe('/my%20index');
    expect(JSON.parse(r.body)).toEqual({ mappings: { a: 1 } });
  });
});

describe('body to form', () => {
  it('round-trips what the form can show', () => {
    const f = emptyForm();
    f.shards = '2';
    f.settings = [newRow('index.refresh_interval', '5s'), newRow('index.hidden', 'false')];
    f.mappings = JSON.stringify({ dynamic: 'strict', properties: { a: { type: 'text' } } }, null, 2);
    const a = newAlias();
    Object.assign(a, { name: 'al', filter: JSON.stringify({ term: { k: 'v' } }, null, 2), searchRouting: 'x,y' });
    f.aliases = [a];
    const back = fit(formToJson(f));
    expect(formToBody(back)).toEqual(formToBody(f));
    expect(back.shards).toBe('2');
    expect(back.settings.map((r) => [r.key, r.value])).toEqual([['index.refresh_interval', '5s'], ['index.hidden', 'false']]);
  });
  it('flattens nested settings and reads shards without the prefix', () => {
    const f = fit('{"settings": {"index": {"number_of_shards": 4, "refresh_interval": "1s"}, "number_of_replicas": "2"}}');
    expect(f.shards).toBe('4');
    expect(f.replicas).toBe('2');
    expect(f.settings.map((r) => [r.key, r.value])).toEqual([['index.refresh_interval', '1s']]);
  });
  it('treats routing as both routings', () => {
    const f = fit('{"aliases": {"a": {"routing": "r"}}}');
    expect([f.aliases[0]?.indexRouting, f.aliases[0]?.searchRouting]).toEqual(['r', 'r']);
  });
  it('keeps unknown top-level keys and blocks the review on them', () => {
    const f = fit('{"settings": {"a": 1}, "weird": [1]}');
    expect(f.extra).toEqual({ weird: [1] });
    expect(problems(f).extraKeys).toEqual(['weird']);
    expect(canReview(problems({ ...f, name: 'ok' }))).toBe(false);
  });
  it('says why the form cannot show a body', () => {
    expect(jsonToForm('{', '').ok).toBe(false);
    const reasons = (text: string) => {
      const r = jsonToForm(text, '');
      return r.ok ? [] : r.reasons.map((x) => x.code);
    };
    expect(reasons('[]')).toEqual(['not_object']);
    expect(reasons('{"settings": []}')).toEqual(['part_not_object']);
    expect(reasons('{"settings": {"index.sort.field": ["a", "b"]}}')).toEqual(['setting_value']);
    expect(reasons('{"settings": {"index.x": null}}')).toEqual(['setting_value']);
    expect(reasons('{"aliases": {"a": 1}}')).toEqual(['alias_not_object']);
    expect(reasons('{"aliases": {"a": {"weird": 1}}}')).toEqual(['alias_key']);
    expect(reasons('{"aliases": {"a": {"is_write_index": false}}}')).toEqual(['alias_key']);
  });
  it('accepts empty text as an empty form and keeps the name', () => {
    const r = jsonToForm('  ', 'keep');
    expect(r.ok && r.form.name).toBe('keep');
  });
});

describe('starting from something', () => {
  it('copies a definition and drops nothing the caller already dropped', () => {
    const base = { ...emptyForm(), name: 'new', replicas: '9', aliases: [newAlias()] };
    const f = applyDefinition(base, {
      settings: { 'index.number_of_shards': '5', 'index.refresh_interval': '2s', 'index.uuid': 'x' },
      mappings: { properties: { a: { type: 'date' } } },
    });
    expect(f.name).toBe('new');
    expect(f.shards).toBe('5');
    expect(f.replicas).toBe('');
    expect(f.settings.map((r) => r.key)).toEqual(['index.refresh_interval']);
    expect(JSON.parse(f.mappings)).toEqual({ properties: { a: { type: 'date' } } });
    expect(f.aliases).toHaveLength(1);
  });
  it('copies a template preview with its aliases', () => {
    const p = { settings: { 'index.number_of_shards': '2' }, mappings: {}, aliases: { x: { filter: { term: { a: 1 } } } } };
    expect(previewHasContent(p)).toBe(true);
    expect(previewHasContent({ settings: {}, mappings: {}, aliases: {} })).toBe(false);
    const f = applyPreview({ ...emptyForm(), name: 'n' }, p);
    expect(f.shards).toBe('2');
    expect(f.mappings).toBe('');
    expect(f.aliases.map((a) => a.name)).toEqual(['x']);
  });
});

describe('mapping templates', () => {
  it('offers valid JSON objects', () => {
    expect(MAPPING_TEMPLATES.map((t) => t.id)).toEqual(['empty', 'strict', 'text_keyword', 'keyword_only', 'date_numeric', 'time_series']);
    for (const t of MAPPING_TEMPLATES) {
      const f = applyMappingTemplate(emptyForm(), t.id);
      expect(typeof JSON.parse(f.mappings)).toBe('object');
    }
    const strict = applyMappingTemplate(emptyForm(), 'strict');
    expect(JSON.parse(strict.mappings).dynamic).toBe('strict');
  });
  it('adds the settings a template needs once', () => {
    const once = applyMappingTemplate(emptyForm(), 'time_series');
    expect(once.settings.map((r) => [r.key, r.value])).toEqual([['index.mode', 'time_series']]);
    const twice = applyMappingTemplate(once, 'time_series');
    expect(twice.settings).toHaveLength(1);
  });
});

describe('validation', () => {
  it('lets an empty form with a good name through', () => {
    expect(canReview(problems({ ...emptyForm(), name: 'ok' }))).toBe(true);
    expect(canReview(problems(emptyForm()))).toBe(false);
  });
  it('checks shards, replicas, rows, mappings, and aliases', () => {
    const f: CreateForm = { ...emptyForm(), name: 'ok', shards: '0', replicas: 'x' };
    const p = problems(f);
    expect([p.shards, p.replicas]).toEqual(['too_low', 'not_integer']);
    const g = emptyForm();
    g.name = 'ok';
    g.settings = [newRow('index.refresh_interval', 'fast'), newRow('index.hidden', 'maybe'), newRow('a b', '1'), newRow('', '1'), newRow('index.codec', 'default'), newRow('codec', 'default'), newRow('index.uuid', 'x'), newRow('index.number_of_shards', '2'), newRow('index.custom', '')];
    const q = problems(g);
    const codes = g.settings.map((r) => q.rows.get(r.id)?.code ?? null);
    expect(codes).toEqual(['value', 'value', 'key_whitespace', 'empty_key', null, 'duplicate', 'read_only', 'fields', 'value']);
    expect(q.duplicateOfFields).toBe(true);
    const m = problems({ ...emptyForm(), name: 'ok', mappings: '{' });
    expect(m.mappings).toBe('invalid');
    expect(problems({ ...emptyForm(), name: 'ok', mappings: '[]' }).mappings).toBe('not_object');
    const a = Object.assign(newAlias(), { name: 'Bad Name', filter: '[1]' });
    const b = Object.assign(newAlias(), { name: 'dup' });
    const c = Object.assign(newAlias(), { name: 'dup' });
    const ap = problems({ ...emptyForm(), name: 'ok', aliases: [a, b, c, newAlias()] });
    expect(ap.aliases.get(a.id)?.name).toEqual(['uppercase', 'chars']);
    expect(ap.aliases.get(a.id)?.filter).toBe('not_object');
    expect(ap.aliases.get(c.id)?.duplicate).toBe(true);
    expect(ap.aliases.has(b.id)).toBe(false);
    expect(ap.aliases.size).toBe(2);
  });
});

describe('settings catalog', () => {
  it('finds entries with or without the prefix', () => {
    expect(indexSettingEntry('refresh_interval')?.type).toBe('duration');
    expect(indexSettingEntry('index.hidden')?.type).toBe('boolean');
    expect(indexSettingEntry('index.codec')?.values).toContain('best_compression');
    expect(indexSettingEntry('index.nothing')).toBeNull();
  });
});

describe('checkJson', () => {
  it('accepts blank and the three parts', () => {
    expect(checkJson('')).toEqual({ ok: true, body: {} });
    expect(checkJson('{"settings": {"a": 1}, "mappings": null}')).toEqual({ ok: true, body: { settings: { a: 1 } } });
  });
  it('names the problem', () => {
    expect(checkJson('{')).toMatchObject({ ok: false, issue: 'invalid' });
    expect(checkJson('[]')).toMatchObject({ ok: false, issue: 'not_object' });
    expect(checkJson('{"x": 1, "y": 2}')).toEqual({ ok: false, issue: 'extra_keys', detail: ['x', 'y'] });
    expect(checkJson('{"settings": [], "aliases": 3}')).toEqual({ ok: false, issue: 'part_not_object', detail: ['settings', 'aliases'] });
  });
});
