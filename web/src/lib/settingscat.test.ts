import { describe, expect, it } from 'vitest';
import type { CatalogEntry } from '../api-types/CatalogEntry';
import type { SettingsCatalog } from '../api-types/SettingsCatalog';
import { SettingsEdits, computeChanges, maskingPersistent, parseInput } from './settingsedit.svelte';
import {
  buildClusterRows,
  compileCatalog,
  controlFor,
  editText,
  filterRows,
  groupOf,
  majorOf,
  parseBytes,
  parseDurationMs,
  patternToRegExp,
  selectOptions,
  toListItems,
  typeHint,
  validateValue,
  valueHint,
} from './settingscat';

const e = (key: string, type: CatalogEntry['type'], extra: Partial<CatalogEntry> = {}): CatalogEntry => ({ key, type, desc: `${key} description`, ...extra });

const catalogData: SettingsCatalog = {
  major: 9,
  doc_base: 'https://docs.example/ref/',
  docs: { alloc: 'allocation-page' },
  static_exceptions: ['logger.level'],
  entries: [
    e('cluster.routing.allocation.enable', 'enum', { values: ['all', 'primaries', 'none'], doc: 'alloc' }),
    e('cluster.max_shards_per_node', 'integer', { min: 1 }),
    e('cluster.blocks.read_only', 'boolean'),
    e('indices.recovery.max_bytes_per_sec', 'bytes'),
    e('cluster.info.update.interval', 'duration'),
    e('cluster.routing.allocation.disk.watermark.low', 'bytes_or_percent'),
    e('cluster.routing.allocation.balance.threshold', 'float', { min: 0, max: 10 }),
    e('cluster.routing.allocation.awareness.attributes', 'list'),
    e('logger.*', 'enum', { values: ['INFO', 'DEBUG'] }),
    e('cluster.remote.*.seeds', 'list'),
    e('cluster.routing.allocation.require.*', 'list'),
    e('slm.retention_schedule', 'string'),
  ],
};
const catalog = compileCatalog(catalogData);

describe('catalog lookup', () => {
  it('finds exact keys and patterns, exact first', () => {
    expect(catalog.lookup('cluster.max_shards_per_node')?.type).toBe('integer');
    expect(catalog.lookup('logger.org.elasticsearch.discovery')?.key).toBe('logger.*');
    expect(catalog.lookup('cluster.remote.eu1.seeds')?.key).toBe('cluster.remote.*.seeds');
    expect(catalog.lookup('cluster.routing.allocation.require._name')?.type).toBe('list');
  });
  it('knows nothing about other keys and honors static exceptions', () => {
    expect(catalog.lookup('node.name')).toBeNull();
    expect(catalog.lookup('logger.level')).toBeNull();
    expect(catalog.lookup('cluster.remote..seeds')).toBeNull();
    expect(catalog.lookup('cluster.remote.eu1.mode')).toBeNull();
  });
  it('builds the documentation link from the page table', () => {
    expect(catalog.docUrl(catalog.lookup('cluster.routing.allocation.enable')!)).toBe('https://docs.example/ref/allocation-page');
    expect(catalog.docUrl(catalog.lookup('cluster.max_shards_per_node')!)).toBeNull();
  });
  it('pattern: * is one or more characters, the rest literal', () => {
    expect(patternToRegExp('a.*.b').test('a.x.b')).toBe(true);
    expect(patternToRegExp('a.*.b').test('a..b')).toBe(false);
    expect(patternToRegExp('a.b').test('aXb')).toBe(false);
    expect(patternToRegExp('logger.*').test('logger._root')).toBe(true);
  });
  it('extracts the major version', () => {
    expect(majorOf('8.19.12')).toBe(8);
    expect(majorOf('9.3.4')).toBe(9);
    expect(majorOf('')).toBeUndefined();
    expect(majorOf(undefined)).toBeUndefined();
  });
});

describe('control selection per type', () => {
  it('maps the catalog type to a control', () => {
    expect(controlFor(e('a', 'boolean'))).toBe('switch');
    expect(controlFor(e('a', 'enum', { values: ['x', 'y'] }))).toBe('select');
    expect(controlFor(e('a', 'integer'))).toBe('number');
    expect(controlFor(e('a', 'float'))).toBe('number');
    expect(controlFor(e('a', 'list'))).toBe('list');
    for (const t of ['duration', 'bytes', 'percent', 'bytes_or_percent', 'string'] as const) expect(controlFor(e('a', t))).toBe('text');
    expect(controlFor(null)).toBe('text');
  });
  it('offers the current value of an enum even when it is not listed', () => {
    const en = e('a', 'enum', { values: ['all', 'none'] });
    expect(selectOptions(en, 'all')).toEqual(['all', 'none']);
    expect(selectOptions(en, 'weird')).toEqual(['weird', 'all', 'none']);
    expect(selectOptions(en, '')).toEqual(['all', 'none']);
  });
  it('shows lists comma separated in the editor', () => {
    expect(editText(e('a', 'list'), ['x', 'y'], '["x","y"]')).toBe('x, y');
    expect(editText(e('a', 'string'), 'v', 'v')).toBe('v');
    expect(editText(null, ['x'], '["x"]')).toBe('["x"]');
  });
  it('describes the expected format', () => {
    expect(typeHint(e('a', 'duration'))).toContain('30s');
    expect(typeHint(e('a', 'integer', { min: 1 }))).toBe('whole number, at least 1');
    expect(typeHint(e('a', 'float', { min: 0, max: 1 }))).toBe('number, 0 to 1');
    expect(typeHint(e('a', 'enum', { values: ['x', 'y'] }))).toBe('x | y');
    expect(typeHint(null)).toBe('text');
  });
});

describe('validation of durations and byte sizes', () => {
  it('parses durations with units and the bare -1 and 0', () => {
    expect(parseDurationMs('30s')).toBe(30_000);
    expect(parseDurationMs('5m')).toBe(300_000);
    expect(parseDurationMs('1.5h')).toBe(5_400_000);
    expect(parseDurationMs('500ms')).toBe(500);
    expect(parseDurationMs('1d')).toBe(86_400_000);
    expect(parseDurationMs('-1')).toBe(-1);
    expect(parseDurationMs('0')).toBe(0);
    for (const bad of ['30', '30 s', 's', '5x', '', '1e3s', '--1']) expect(parseDurationMs(bad), bad).toBeNull();
  });
  it('parses byte sizes', () => {
    expect(parseBytes('512mb')).toBe(512 * 1024 ** 2);
    expect(parseBytes('1GB')).toBe(1024 ** 3);
    expect(parseBytes('10k')).toBe(10 * 1024);
    expect(parseBytes('0.5gb')).toBe(0.5 * 1024 ** 3);
    expect(parseBytes('-1')).toBe(-1);
    expect(parseBytes('100b')).toBe(100);
    for (const bad of ['512', 'mb', '5 mb', '5xb', '']) expect(parseBytes(bad), bad).toBeNull();
  });
  it('validates each type', () => {
    const v = (entry: CatalogEntry | null, text: string) => validateValue(entry, text);
    expect(v(e('a', 'boolean'), 'true')).toBeNull();
    expect(v(e('a', 'boolean'), 'yes')).toMatch(/true or false/);
    expect(v(e('a', 'integer', { min: 1 }), '5')).toBeNull();
    expect(v(e('a', 'integer', { min: 1 }), '0')).toMatch(/minimum is 1/);
    expect(v(e('a', 'integer'), '1.5')).toMatch(/whole number/);
    expect(v(e('a', 'integer', { min: -1 }), '-1')).toBeNull();
    expect(v(e('a', 'float', { min: 0, max: 1 }), '0.45')).toBeNull();
    expect(v(e('a', 'float', { min: 0, max: 1 }), '1.5')).toMatch(/maximum is 1/);
    expect(v(e('a', 'float'), 'abc')).toMatch(/number/);
    expect(v(e('a', 'duration'), '30s')).toBeNull();
    expect(v(e('a', 'duration'), '30')).toMatch(/unit/);
    expect(v(e('a', 'bytes'), '40mb')).toBeNull();
    expect(v(e('a', 'bytes'), '40')).toMatch(/unit/);
    expect(v(e('a', 'percent'), '85%')).toBeNull();
    expect(v(e('a', 'percent'), '0.85')).toBeNull();
    expect(v(e('a', 'percent'), '101%')).toMatch(/percentage/);
    expect(v(e('a', 'percent'), '2')).toMatch(/percentage/);
    expect(v(e('a', 'bytes_or_percent'), '85%')).toBeNull();
    expect(v(e('a', 'bytes_or_percent'), '10gb')).toBeNull();
    expect(v(e('a', 'bytes_or_percent'), 'lots')).toMatch(/percentage/);
    expect(v(e('a', 'enum', { values: ['all', 'none'] }), 'all')).toBeNull();
    expect(v(e('a', 'enum', { values: ['all', 'none'] }), 'some')).toMatch(/one of: all, none/);
    expect(v(e('a', 'string'), 'x')).toBeNull();
    expect(v(e('a', 'string'), '  ')).toMatch(/empty/);
    expect(v(null, 'anything')).toBeNull();
  });
  it('shows a readable form of a value', () => {
    expect(valueHint(e('a', 'duration'), '300s')).toBe('= 5m 00s');
    expect(valueHint(e('a', 'duration'), '-1')).toBe('disabled or unlimited');
    expect(valueHint(e('a', 'bytes'), '1gb')).toBe('= 1.00 GB');
    expect(valueHint(e('a', 'bytes'), '-1')).toBe('unlimited');
    expect(valueHint(e('a', 'bytes'), 'x')).toBeNull();
    expect(valueHint(e('a', 'boolean'), 'true')).toBeNull();
    expect(valueHint(null, '1')).toBeNull();
  });
});

describe('rows, sources and filters', () => {
  const rows = buildClusterRows({
    persistent: { 'cluster.max_shards_per_node': '2000', 'cluster.routing.allocation.enable': 'primaries', 'logger.org.foo': 'DEBUG' },
    transient: { 'cluster.routing.allocation.enable': 'none', 'search.max_buckets': '10' },
    defaults: {
      'cluster.blocks.read_only': 'false',
      'cluster.info.update.interval': '30s',
      'indices.recovery.max_bytes_per_sec': '40mb',
      'node.name': 'n1',
      'http.port': '9200-9300',
    },
    catalog,
    extraKeys: ['cluster.remote.eu1.seeds'],
  });
  const by = (k: string) => rows.find((r) => r.key === k)!;

  it('merges defaults, persistent, transient and staged additions', () => {
    expect(rows.map((r) => r.key)).toContain('http.port');
    expect(by('cluster.remote.eu1.seeds').dynamic).toBe(true);
    expect(by('cluster.remote.eu1.seeds').source).toBe('default');
  });
  it('transient wins over persistent over default, and keeps both values', () => {
    const r = by('cluster.routing.allocation.enable');
    expect(r.source).toBe('transient');
    expect(r.value).toBe('none');
    expect(r.persistent).toBe('primaries');
    expect(r.transient).toBe('none');
    expect(by('cluster.max_shards_per_node').source).toBe('persistent');
    expect(by('cluster.blocks.read_only').source).toBe('default');
    expect(by('cluster.blocks.read_only').persistent).toBeUndefined();
  });
  it('an explicit key is dynamic even without a catalog entry', () => {
    expect(by('search.max_buckets').entry).toBeNull();
    expect(by('search.max_buckets').dynamic).toBe(true);
    expect(by('node.name').dynamic).toBe(false);
    expect(by('http.port').dynamic).toBe(false);
    expect(by('logger.org.foo').entry?.key).toBe('logger.*');
  });
  it('groups by the parent path, two segments at most', () => {
    expect(groupOf('cluster.routing.allocation.enable')).toBe('cluster.routing');
    expect(groupOf('indices.recovery.max_bytes_per_sec')).toBe('indices.recovery');
    expect(groupOf('search.max_buckets')).toBe('search');
    expect(groupOf('cluster.max_shards_per_node')).toBe('cluster');
    expect(groupOf('standalone')).toBe('standalone');
  });
  it('sorts so that a section is contiguous', () => {
    const seen: string[] = [];
    for (const r of rows) if (seen[seen.length - 1] !== r.group) seen.push(r.group);
    expect(new Set(seen).size).toBe(seen.length);
  });
  it('hides non-dynamic settings unless asked', () => {
    const f = { search: '', onlyOverridden: false, showNonDynamic: false };
    const keys = (x: typeof rows) => x.map((r) => r.key);
    expect(keys(filterRows(rows, f))).not.toContain('node.name');
    expect(keys(filterRows(rows, { ...f, showNonDynamic: true }))).toContain('node.name');
  });
  it('filters by search (key, value, description) and by overridden', () => {
    const all = { search: '', onlyOverridden: false, showNonDynamic: true };
    expect(filterRows(rows, { ...all, search: 'RECOVERY' }).map((r) => r.key)).toEqual(['indices.recovery.max_bytes_per_sec']);
    expect(filterRows(rows, { ...all, search: '9200-9300' }).map((r) => r.key)).toEqual(['http.port']);
    expect(filterRows(rows, { ...all, search: 'info.update.interval description' }).map((r) => r.key)).toEqual(['cluster.info.update.interval']);
    const over = filterRows(rows, { ...all, onlyOverridden: true }).map((r) => r.key);
    expect(over).toEqual(expect.arrayContaining(['cluster.max_shards_per_node', 'search.max_buckets', 'logger.org.foo']));
    expect(over).not.toContain('node.name');
  });
  it('keeps rows with a staged edit visible', () => {
    const f = { search: 'zzz', onlyOverridden: true, showNonDynamic: false };
    expect(filterRows(rows, f, new Set(['node.name'])).map((r) => r.key)).toEqual(['node.name']);
  });
  it('builds section headers with counts and honors collapsed sections', () => {
    const f = { search: '', onlyOverridden: false, showNonDynamic: false };
    const visible = filterRows(rows, f);
    const items = toListItems(visible, new Set(), false);
    const groups = items.filter((i) => i.kind === 'group');
    expect(groups.length).toBeGreaterThan(2);
    const routing = groups.find((g) => g.kind === 'group' && g.name === 'cluster.routing');
    expect(routing).toMatchObject({ count: 1, overridden: 1, collapsed: false });
    const folded = toListItems(visible, new Set(['cluster.routing']), false);
    expect(folded.filter((i) => i.kind === 'row').length).toBe(items.filter((i) => i.kind === 'row').length - 1);
    // A search shows everything regardless of the collapsed state.
    expect(toListItems(visible, new Set(['cluster.routing']), true).length).toBe(items.length);
  });
});

describe('staged edits with a target', () => {
  const persistent = { 'cluster.max_shards_per_node': '2000' };
  const transient = { 'cluster.max_shards_per_node': '1500', 'search.max_buckets': '10' };

  it('compares against the settings of the chosen target', () => {
    const edits = { 'cluster.max_shards_per_node': { kind: 'set', text: '1500' } } as const;
    // Persistent holds 2000: 1500 is a change. Transient already holds 1500: no change.
    expect(computeChanges(persistent, edits).changes).toMatchObject([{ key: 'cluster.max_shards_per_node', kind: 'modify', old: '2000', new: '1500' }]);
    expect(computeChanges(transient, edits).changes).toEqual([]);
  });
  it('a reset only counts where the target holds the key', () => {
    const edits = { 'search.max_buckets': { kind: 'reset' } } as const;
    expect(computeChanges(persistent, edits).changes).toEqual([]);
    expect(computeChanges(transient, edits).changes).toMatchObject([{ key: 'search.max_buckets', kind: 'reset', value: null }]);
  });
  it('sends a list as an array and refuses an empty one', () => {
    const edits = new SettingsEdits();
    edits.setText('cluster.routing.allocation.awareness.attributes', 'zone, rack', true);
    expect(computeChanges({}, edits.edits).changes[0]?.value).toEqual(['zone', 'rack']);
    edits.setText('x', ' , ', true);
    expect(computeChanges({}, edits.edits).errors['x']).toMatch(/empty/);
    expect(parseInput('a, b', undefined, true)).toEqual({ ok: true, value: ['a', 'b'] });
    expect(parseInput('a, b')).toEqual({ ok: true, value: 'a, b' });
  });
  it('lets a type check refuse a staged text', () => {
    const edits = new SettingsEdits();
    edits.setText('cluster.info.update.interval', '30');
    const validate = (k: string, t: string) => validateValue(catalog.lookup(k), t);
    const r = computeChanges({}, edits.edits, validate);
    expect(r.changes).toEqual([]);
    expect(r.errors['cluster.info.update.interval']).toMatch(/unit/);
    edits.setText('cluster.info.update.interval', '45s');
    expect(computeChanges({}, edits.edits, validate).changes[0]?.new).toBe('45s');
  });
  it('lists the persistent keys a transient change masks', () => {
    const ch = computeChanges(transient, { 'a.b': { kind: 'set', text: '1' }, 'c.d': { kind: 'reset' } }).changes;
    expect(maskingPersistent(ch, { 'a.b': 'x', 'c.d': 'y' })).toEqual(['a.b']);
    expect(maskingPersistent(ch, {})).toEqual([]);
  });
  it('the edit state discards and clears', () => {
    const edits = new SettingsEdits();
    edits.setText('a.b', '1');
    edits.reset('c.d');
    expect(edits.keys.sort()).toEqual(['a.b', 'c.d']);
    edits.discard('a.b');
    expect(edits.has('a.b')).toBe(false);
    edits.clear();
    expect(edits.keys).toEqual([]);
  });
});
