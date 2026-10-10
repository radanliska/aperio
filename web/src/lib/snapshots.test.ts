import { describe, expect, it } from 'vitest';
import type { RepositoryRow } from '../api-types/RepositoryRow';
import type { RestorePreview } from '../api-types/RestorePreview';
import type { RunningSnapshot } from '../api-types/RunningSnapshot';
import {
  MASK,
  createBody,
  deleteBody,
  deleteNames,
  deleteRequest,
  draftFromRepository,
  emptyCreateDraft,
  emptyFs,
  emptyRestoreDraft,
  emptyS3,
  formatElapsed,
  fsFromSettings,
  fsSettings,
  hasMasked,
  isDateMath,
  jsonFitsForm,
  nextSnapshotSort,
  parseMetadata,
  parseRepoJson,
  previewParams,
  renameIncomplete,
  repoFormBody,
  repoFormProblems,
  repoPutRequest,
  repositoryNameProblem,
  restoreBody,
  restoreRequest,
  s3FromSettings,
  s3Settings,
  snapshotCreateRequest,
  snapshotNameProblem,
  snapshotParams,
  snapshotPercent,
  splitList,
  stateTone,
  summarizePreview,
  toggleState,
  validSize,
} from './snapshots';

describe('list query', () => {
  it('leaves out an empty sort, search and state filter', () => {
    const q = { sort: '', dir: 'asc' as const, q: '  ', states: [] };
    expect(snapshotParams(q, 0, 200)).toEqual({
      offset: 0,
      limit: 200,
      sort: undefined,
      dir: undefined,
      q: undefined,
      state: undefined,
    });
    expect(snapshotParams({ sort: 'name', dir: 'desc', q: ' nightly-* ', states: ['FAILED', 'PARTIAL'] }, 400, 200)).toEqual({
      offset: 400,
      limit: 200,
      sort: 'name',
      dir: 'desc',
      q: 'nightly-*',
      state: 'FAILED,PARTIAL',
    });
  });

  it('starts a new column in its natural direction and flips the same one', () => {
    expect(nextSnapshotSort({ sort: '', dir: 'asc' }, 'name')).toEqual({ sort: 'name', dir: 'asc' });
    expect(nextSnapshotSort({ sort: 'name', dir: 'asc' }, 'start')).toEqual({ sort: 'start', dir: 'desc' });
    expect(nextSnapshotSort({ sort: 'start', dir: 'desc' }, 'start')).toEqual({ sort: 'start', dir: 'asc' });
    expect(nextSnapshotSort({ sort: 'start', dir: 'desc' }, 'duration')).toEqual({ sort: 'duration', dir: 'desc' });
  });

  it('toggles states in a fixed order', () => {
    expect(toggleState([], 'FAILED')).toEqual(['FAILED']);
    expect(toggleState(['FAILED'], 'SUCCESS')).toEqual(['SUCCESS', 'FAILED']);
    expect(toggleState(['SUCCESS', 'FAILED'], 'SUCCESS')).toEqual(['FAILED']);
  });

  it('maps states to tones', () => {
    expect(stateTone('SUCCESS')).toBe('ok');
    expect(stateTone('PARTIAL')).toBe('warn');
    expect(stateTone('FAILED')).toBe('bad');
    expect(stateTone('IN_PROGRESS')).toBe('run');
    expect(stateTone('STARTED')).toBe('run');
    expect(stateTone('???')).toBe('muted');
  });
});

describe('names', () => {
  it('checks snapshot names like the server', () => {
    for (const ok of ['snap-1', 'nightly.2026', 'a_b', 'x:y']) expect(snapshotNameProblem(ok, false), ok).toBeNull();
    expect(snapshotNameProblem('', false)).toBe('empty');
    expect(snapshotNameProblem('_x', false)).toBe('leading');
    expect(snapshotNameProblem('Upper', false)).toBe('uppercase');
    for (const bad of ['a b', 'a,b', 'a*', 'a/b', 'a\\b', 'a#b', 'a?b', 'a"b', 'a<b', 'a\nb']) {
      expect(snapshotNameProblem(bad, false), JSON.stringify(bad)).toBe('chars');
    }
    expect(snapshotNameProblem('a'.repeat(256), false)).toBe('too_long');
  });

  it('allows date math only when creating', () => {
    expect(isDateMath('<nightly-{now/d}>')).toBe(true);
    expect(isDateMath('<>')).toBe(false);
    expect(isDateMath('nightly')).toBe(false);
    expect(snapshotNameProblem('<nightly-{now/d}>', true)).toBeNull();
    expect(snapshotNameProblem('<nightly-{now/d}>', false)).toBe('chars');
    expect(snapshotNameProblem('<a\nb>', true)).toBe('chars');
  });

  it('allows uppercase in a repository name', () => {
    expect(repositoryNameProblem('My-Repo')).toBeNull();
    expect(repositoryNameProblem('a b')).toBe('chars');
    expect(repositoryNameProblem('_r')).toBe('leading');
    expect(repositoryNameProblem('')).toBe('empty');
  });

  it('splits lists typed with commas or lines', () => {
    expect(splitList('a, b\nc,,a ')).toEqual(['a', 'b', 'c']);
    expect(splitList('  ')).toEqual([]);
  });
});

describe('repository forms', () => {
  it('builds the fs body and leaves empty options out', () => {
    const fs = { ...emptyFs(), location: ' /backups/x ', chunk_size: '1gb', max_snapshot_bytes_per_sec: '40mb' };
    expect(fsSettings(fs)).toEqual({
      location: '/backups/x',
      compress: true,
      chunk_size: '1gb',
      max_snapshot_bytes_per_sec: '40mb',
    });
    expect(repoFormBody('fs', fs, emptyS3(), true)).toEqual({ type: 'fs', settings: fsSettings(fs) });
    expect(repoFormBody('fs', fs, emptyS3(), false)['verify']).toBe(false);
  });

  it('builds the s3 body', () => {
    const s3 = { ...emptyS3(), bucket: 'b', base_path: 'prod/es', compress: false, storage_class: 'standard_ia' };
    expect(s3Settings(s3)).toEqual({ bucket: 'b', base_path: 'prod/es', compress: false, storage_class: 'standard_ia' });
    expect(repoFormBody('s3', emptyFs(), s3, true)).toEqual({ type: 's3', settings: s3Settings(s3) });
  });

  it('reads a form back and reports the settings it has no field for', () => {
    const fs = fsFromSettings({ location: '/b', compress: 'false', chunk_size: '10mb', readonly: 'true' });
    expect(fs.form).toMatchObject({ location: '/b', compress: false, chunk_size: '10mb' });
    expect(fs.extra).toEqual(['readonly']);
    expect(fsFromSettings({ location: '/b' }).form.compress).toBe(true);
    const s3 = s3FromSettings({ bucket: 'b', client: 'default', access_key: MASK });
    expect(s3.form.bucket).toBe('b');
    expect(s3.extra).toEqual(['access_key']);
  });

  it('opens an existing repository as a form, or as JSON when the form would lose settings', () => {
    const row = (type: string, settings: Record<string, unknown>): RepositoryRow => ({ name: 'r', type, summary: '', settings });
    const fs = draftFromRepository(row('fs', { location: '/b' }));
    expect(fs).toMatchObject({ name: 'r', kind: 'fs', jsonMode: false });
    expect(fs.fs.location).toBe('/b');
    const odd = draftFromRepository(row('fs', { location: '/b', readonly: 'true' }));
    expect(odd.jsonMode).toBe(true);
    const s3 = draftFromRepository(row('s3', { bucket: 'b', secret_key: MASK }));
    expect(s3.jsonMode).toBe(true);
    expect(hasMasked(s3.json)).toBe(true);
    const url = draftFromRepository(row('url', { url: 'https://h/r' }));
    expect(url).toMatchObject({ kind: 'other', jsonMode: true });
    expect(JSON.parse(url.json)).toEqual({ type: 'url', settings: { url: 'https://h/r' } });
  });

  it('validates the raw JSON body', () => {
    expect(parseRepoJson('{"type":"url","settings":{"url":"x"}}').ok).toBe(true);
    expect(parseRepoJson('{')).toEqual({ ok: false, problem: 'syntax' });
    expect(parseRepoJson('[]')).toEqual({ ok: false, problem: 'not_object' });
    expect(parseRepoJson('{"settings":{}}')).toEqual({ ok: false, problem: 'no_type' });
    expect(parseRepoJson('{"type":"fs"}')).toEqual({ ok: false, problem: 'no_settings' });
    expect(parseRepoJson('{"type":"fs","settings":[]}')).toEqual({ ok: false, problem: 'no_settings' });
  });

  it('knows when the JSON can go back to the form', () => {
    expect(jsonFitsForm('fs', '{"type":"fs","settings":{"location":"/b"}}')).toBe(true);
    expect(jsonFitsForm('fs', '{"type":"fs","settings":{"location":"/b","readonly":true}}')).toBe(false);
    expect(jsonFitsForm('fs', '{"type":"s3","settings":{"bucket":"b"}}')).toBe(false);
    expect(jsonFitsForm('s3', '{"type":"s3","settings":{"bucket":"b"}}')).toBe(true);
    expect(jsonFitsForm('s3', 'nope')).toBe(false);
  });

  it('finds masked secrets', () => {
    expect(hasMasked('{"settings":{"password":"********"}}')).toBe(true);
    expect(hasMasked('{"settings":{"password":"real"}}')).toBe(false);
  });

  it('checks the form fields', () => {
    expect(repoFormProblems('fs', emptyFs(), emptyS3())).toEqual({ location: 'location' });
    expect(repoFormProblems('fs', { ...emptyFs(), location: '/b', chunk_size: '10 parsecs' }, emptyS3())).toEqual({ chunk_size: 'size' });
    expect(repoFormProblems('fs', { ...emptyFs(), location: '/b', chunk_size: '1gb', max_restore_bytes_per_sec: '0' }, emptyS3())).toEqual({});
    expect(repoFormProblems('s3', emptyFs(), emptyS3())).toEqual({ bucket: 'bucket' });
    expect(repoFormProblems('s3', emptyFs(), { ...emptyS3(), bucket: 'b' })).toEqual({});
    for (const ok of ['', '10mb', '1.5GB', '0', '512 kb']) expect(validSize(ok), ok).toBe(true);
    for (const bad of ['mb', '-1', '1 xb']) expect(validSize(bad), bad).toBe(false);
  });
});

describe('requests shown in the review', () => {
  it('shows the repository request without the app-only verify flag in the body', () => {
    const r = repoPutRequest('my repo', { type: 'fs', settings: { location: '/b' }, verify: false });
    expect(r.method).toBe('PUT');
    expect(r.path).toBe('/_snapshot/my%20repo?verify=false');
    expect(JSON.parse(r.body)).toEqual({ type: 'fs', settings: { location: '/b' } });
    expect(repoPutRequest('r', { type: 'fs', settings: {} }).path).toBe('/_snapshot/r');
  });

  it('shows create, restore and delete as Elasticsearch gets them', () => {
    expect(snapshotCreateRequest('r', '<n-{now/d}>', { partial: true })).toEqual({
      method: 'PUT',
      path: '/_snapshot/r/%3Cn-%7Bnow%2Fd%7D%3E?wait_for_completion=false',
      body: '{\n  "partial": true\n}',
    });
    const r = restoreRequest('r', 's1', { indices: ['a*'] });
    expect(r.method).toBe('POST');
    expect(r.path).toBe('/_snapshot/r/s1/_restore?wait_for_completion=false');
    expect(JSON.parse(r.body)).toEqual({ indices: ['a*'] });
    expect(deleteRequest('r', ['a', 'b'])).toEqual({ method: 'DELETE', path: '/_snapshot/r/a,b', body: '' });
  });
});

describe('create', () => {
  it('states every option and leaves out what is empty', () => {
    expect(createBody(emptyCreateDraft())).toEqual({ ignore_unavailable: false, include_global_state: true, partial: false });
    const body = createBody({
      ...emptyCreateDraft(),
      indices: 'logs-*, -logs-2026.01.*\nmetrics',
      partial: true,
      metadata: '{"by":"me"}',
    });
    expect(body).toEqual({
      indices: ['logs-*', '-logs-2026.01.*', 'metrics'],
      ignore_unavailable: false,
      include_global_state: true,
      partial: true,
      metadata: { by: 'me' },
    });
  });

  it('checks the metadata text', () => {
    expect(parseMetadata('')).toEqual({ ok: true, value: undefined });
    expect(parseMetadata('{"a":1}')).toEqual({ ok: true, value: { a: 1 } });
    expect(parseMetadata('[1]')).toEqual({ ok: false });
    expect(parseMetadata('{')).toEqual({ ok: false });
    expect(parseMetadata('"x"')).toEqual({ ok: false });
  });
});

describe('restore', () => {
  it('builds the body, with a rename only when both parts are given', () => {
    expect(restoreBody(emptyRestoreDraft())).toEqual({
      include_global_state: false,
      include_aliases: true,
      partial: false,
      ignore_unavailable: false,
    });
    const d = {
      ...emptyRestoreDraft(),
      indices: 'logs-*',
      rename_pattern: '(.+)',
      rename_replacement: 'restored-$1',
      index_settings: '{"index.number_of_replicas":0}',
      ignore_index_settings: 'index.refresh_interval, index.blocks.write',
    };
    expect(restoreBody(d)).toMatchObject({
      indices: ['logs-*'],
      rename_pattern: '(.+)',
      rename_replacement: 'restored-$1',
      index_settings: { 'index.number_of_replicas': 0 },
      ignore_index_settings: ['index.refresh_interval', 'index.blocks.write'],
    });
    expect(restoreBody({ ...emptyRestoreDraft(), rename_pattern: '(.+)' })).not.toHaveProperty('rename_pattern');
  });

  it('notices an incomplete rename', () => {
    expect(renameIncomplete(emptyRestoreDraft())).toBe(false);
    expect(renameIncomplete({ ...emptyRestoreDraft(), rename_pattern: 'a' })).toBe(true);
    expect(renameIncomplete({ ...emptyRestoreDraft(), rename_replacement: 'b' })).toBe(true);
    expect(renameIncomplete({ ...emptyRestoreDraft(), rename_pattern: 'a', rename_replacement: 'b' })).toBe(false);
  });

  it('asks the preview for what is typed', () => {
    expect(previewParams(emptyRestoreDraft())).toEqual({ indices: undefined, rename_pattern: undefined, rename_replacement: undefined });
    expect(
      previewParams({ ...emptyRestoreDraft(), indices: 'a*, b', rename_pattern: '(.+)', rename_replacement: '' }),
    ).toEqual({ indices: 'a*,b', rename_pattern: '(.+)', rename_replacement: '' });
  });

  it('summarizes the preview: open collisions block, closed ones are replaced', () => {
    const p: RestorePreview = {
      snapshot_indices: 5,
      matched: 4,
      conflicts: 2,
      truncated: false,
      rename_error: null,
      rows: [
        { source: 'a', target: 'a', exists: true, open: true },
        { source: 'b', target: 'b', exists: true, open: true },
        { source: 'c', target: 'c', exists: true, open: false },
        { source: 'd', target: 'd', exists: false, open: false },
      ],
    };
    expect(summarizePreview(p)).toEqual({ matched: 4, conflicts: 2, replacing: 1, shown: 4, truncated: false });
  });
});

describe('delete', () => {
  it('names every snapshot once and sends the same list as its confirmation', () => {
    expect(deleteNames(['b', 'a', 'b'])).toEqual(['b', 'a']);
    expect(deleteNames(new Set(['x']))).toEqual(['x']);
    expect(deleteBody(['a', 'b'])).toEqual({ names: ['a', 'b'], confirm_names: ['a', 'b'] });
  });
});

describe('progress', () => {
  const running = (o: Partial<RunningSnapshot>): RunningSnapshot => ({
    repository: 'r',
    snapshot: 's',
    state: 'STARTED',
    start_time: 1,
    elapsed_ms: 1000,
    shards: { total: 10, done: 4, failed: 0, started: 6, initializing: 0, finalizing: 0 },
    bytes_total: null,
    bytes_processed: null,
    files_total: null,
    files_processed: null,
    ...o,
  });

  it('uses the bytes when the size is known, else the shards', () => {
    expect(snapshotPercent(running({}))).toBe(40);
    expect(snapshotPercent(running({ bytes_total: 1000, bytes_processed: 250 }))).toBe(25);
    expect(snapshotPercent(running({ bytes_total: 100, bytes_processed: 500 }))).toBe(100);
    expect(snapshotPercent(running({ shards: { total: 0, done: 0, failed: 0, started: 0, initializing: 0, finalizing: 0 } }))).toBeNull();
  });

  it('formats elapsed times', () => {
    expect(formatElapsed(null)).toBe('—');
    expect(formatElapsed(340)).toBe('340 ms');
    expect(formatElapsed(12_000)).toBe('12 s');
    expect(formatElapsed(185_000)).toBe('3 min 05 s');
    expect(formatElapsed(3_720_000)).toBe('1 h 02 min');
  });
});
