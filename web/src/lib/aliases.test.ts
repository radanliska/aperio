import { describe, expect, it } from 'vitest';
import type { AliasInfo } from '../api-types/AliasInfo';
import { ApiError } from './api';
import {
  ACTIONS_TEMPLATE,
  addAction,
  aliasErrorText,
  aliasNameProblem,
  aliasParams,
  actionsJson,
  checkActionsText,
  emptyForm,
  formFromInfo,
  formIsValid,
  formProblems,
  hasRemove,
  indexNameProblem,
  MAX_ACTIONS,
  moveActions,
  moveProblem,
  nextAliasSort,
  parseFilter,
  removeAction,
  summarize,
} from './aliases';

const info = (over: Partial<AliasInfo> = {}): AliasInfo => ({
  alias: 'logs',
  filter: null,
  index_routing: '',
  search_routing: '',
  is_write_index: null,
  is_hidden: false,
  ...over,
});

describe('query and sort', () => {
  it('leaves out an empty sort, direction and filter', () => {
    expect(aliasParams({ sort: '', dir: 'desc', q: '  ' }, 0, 200)).toEqual({
      offset: 0,
      limit: 200,
      sort: undefined,
      dir: undefined,
      q: undefined,
    });
    expect(aliasParams({ sort: 'index', dir: 'desc', q: ' a-* ' }, 400, 200)).toEqual({
      offset: 400,
      limit: 200,
      sort: 'index',
      dir: 'desc',
      q: 'a-*',
    });
  });

  it('flips the direction on the same column and starts a new column ascending', () => {
    expect(nextAliasSort({ sort: '', dir: 'asc' }, 'alias')).toEqual({ sort: 'alias', dir: 'asc' });
    expect(nextAliasSort({ sort: 'alias', dir: 'asc' }, 'alias')).toEqual({ sort: 'alias', dir: 'desc' });
    expect(nextAliasSort({ sort: 'alias', dir: 'desc' }, 'index')).toEqual({ sort: 'index', dir: 'asc' });
  });
});

describe('names', () => {
  it('checks alias names like Elasticsearch', () => {
    expect(aliasNameProblem('logs-2026.11')).toBeNull();
    expect(aliasNameProblem('.hidden')).toBeNull();
    expect(aliasNameProblem('')).toBe('empty');
    expect(aliasNameProblem('a'.repeat(256))).toBe('too_long');
    expect(aliasNameProblem('é'.repeat(128))).toBe('too_long'); // 256 bytes
    expect(aliasNameProblem('.')).toBe('dot');
    expect(aliasNameProblem('..')).toBe('dot');
    for (const lead of ['_a', '-a', '+a']) expect(aliasNameProblem(lead)).toBe('leading');
    expect(aliasNameProblem('Upper')).toBe('uppercase');
    for (const bad of ['a b', 'a,b', 'a/b', 'a?b', 'a#b', 'a:b', 'a"b', 'a\\b', 'a<b', 'a>b', 'a|b', 'a\tb']) {
      expect(aliasNameProblem(bad), bad).toBe('chars');
    }
    expect(aliasNameProblem('a*')).toBe('wildcard');
  });

  it('lets index names be patterns only where asked', () => {
    expect(indexNameProblem('logs-*')).toBe('wildcard');
    expect(indexNameProblem('logs-*', true)).toBeNull();
    expect(indexNameProblem('Logs')).toBeNull();
    expect(indexNameProblem('_all', true)).toBeNull();
    expect(indexNameProblem('_all')).toBe('leading');
  });
});

describe('the form', () => {
  it('builds a minimal add action', () => {
    const f = { ...emptyForm(), index: ' i1 ', alias: ' a1 ' };
    expect(addAction(f)).toEqual({ add: { index: 'i1', alias: 'a1' } });
  });

  it('carries filter, routing, write index and hidden', () => {
    const f = {
      ...emptyForm(),
      index: 'i1',
      alias: 'a1',
      filter: '{"term":{"k":"v"}}',
      indexRouting: 'r1',
      searchRouting: 'r1,r2',
      writeIndex: true,
      hidden: true,
    };
    expect(addAction(f)).toEqual({
      add: {
        index: 'i1',
        alias: 'a1',
        filter: { term: { k: 'v' } },
        index_routing: 'r1',
        search_routing: 'r1,r2',
        is_write_index: true,
        is_hidden: true,
      },
    });
  });

  it('keeps an explicit "not the write index" when editing', () => {
    const f = formFromInfo('i1', info({ is_write_index: false }));
    expect(f.keepWriteFalse).toBe(true);
    expect(addAction(f)).toEqual({ add: { index: 'i1', alias: 'logs', is_write_index: false } });
    expect(addAction({ ...f, writeIndex: true })).toEqual({ add: { index: 'i1', alias: 'logs', is_write_index: true } });
  });

  it('fills the form from an existing alias, the filter pretty printed', () => {
    const f = formFromInfo('i1', info({ filter: { term: { a: 1 } }, index_routing: 'x', is_hidden: true, is_write_index: true }));
    expect(f).toMatchObject({ index: 'i1', alias: 'logs', indexRouting: 'x', writeIndex: true, hidden: true });
    expect(JSON.parse(f.filter)).toEqual({ term: { a: 1 } });
    expect(f.filter).toContain('\n');
  });

  it('parses the filter: blank is none, an object is required', () => {
    expect(parseFilter('  ')).toEqual({ ok: true, value: undefined });
    expect(parseFilter('{"a":1}')).toEqual({ ok: true, value: { a: 1 } });
    expect(parseFilter('{')).toEqual({ ok: false, reason: 'invalid' });
    expect(parseFilter('[1]')).toEqual({ ok: false, reason: 'not_object' });
    expect(parseFilter('"s"')).toEqual({ ok: false, reason: 'not_object' });
    expect(parseFilter('null')).toEqual({ ok: false, reason: 'not_object' });
  });

  it('collects the problems of the form; an edit does not recheck the alias name', () => {
    const f = { ...emptyForm(), index: '', alias: 'BadName', filter: '[' };
    expect(formProblems(f, false)).toEqual({ index: 'empty', alias: 'uppercase', filter: 'invalid' });
    expect(formProblems(f, true).alias).toBeNull();
    expect(formIsValid(formProblems({ ...emptyForm(), index: 'i', alias: 'a' }, false))).toBe(true);
    expect(formIsValid(formProblems(f, false))).toBe(false);
  });
});

describe('move alias', () => {
  it('removes from the old index, then adds to the new one', () => {
    expect(moveActions({ alias: 'a', from: 'i1', to: 'i2', makeWrite: false, copy: null })).toEqual([
      { remove: { index: 'i1', alias: 'a' } },
      { add: { index: 'i2', alias: 'a' } },
    ]);
  });

  it('can make the new index the write index and carry the old settings over', () => {
    const copy = info({ alias: 'a', filter: { term: { t: 1 } }, index_routing: 'r', search_routing: 's', is_hidden: true, is_write_index: false });
    expect(moveActions({ alias: 'a', from: 'i1', to: 'i2', makeWrite: true, copy })).toEqual([
      { remove: { index: 'i1', alias: 'a' } },
      {
        add: {
          index: 'i2',
          alias: 'a',
          filter: { term: { t: 1 } },
          index_routing: 'r',
          search_routing: 's',
          is_hidden: true,
          is_write_index: true,
        },
      },
    ]);
    // The old write flag is never copied: the choice is the checkbox.
    const plain = moveActions({ alias: 'a', from: 'i1', to: 'i2', makeWrite: false, copy });
    expect(JSON.stringify(plain)).not.toContain('is_write_index');
  });

  it('names what is missing', () => {
    expect(moveProblem({ alias: '', from: '', to: '' })).toBe('no_alias');
    expect(moveProblem({ alias: 'a', from: '', to: 'i2' })).toBe('no_from');
    expect(moveProblem({ alias: 'a', from: 'i1', to: '' })).toBe('to_index');
    expect(moveProblem({ alias: 'a', from: 'i1', to: 'i*' })).toBe('to_index');
    expect(moveProblem({ alias: 'a', from: 'i1', to: ' i1 ' })).toBe('same');
    expect(moveProblem({ alias: 'a', from: 'i1', to: 'i2' })).toBeNull();
  });
});

describe('the review', () => {
  it('summarizes add and remove actions', () => {
    const s = summarize({
      add: { indices: ['i1', 'i2'], alias: 'a', filter: {}, routing: 'r', index_routing: 'r', search_routing: 's', is_write_index: true },
    });
    expect(s).toEqual({
      kind: 'add',
      indices: ['i1', 'i2'],
      aliases: ['a'],
      filter: true,
      routing: 'r / s',
      write: true,
      hidden: false,
    });
    expect(summarize(removeAction('i1', 'a'))).toMatchObject({ kind: 'remove', indices: ['i1'], aliases: ['a'] });
  });

  it('finds removals and prints exactly the body that is sent', () => {
    const add = addAction({ ...emptyForm(), index: 'i', alias: 'a' });
    expect(hasRemove([add])).toBe(false);
    expect(hasRemove([add, removeAction('i', 'b')])).toBe(true);
    expect(JSON.parse(actionsJson([add]))).toEqual({ actions: [{ add: { index: 'i', alias: 'a' } }] });
  });
});

describe('a hand-written action list', () => {
  const code = (text: string) => {
    const r = checkActionsText(text);
    return r.ok ? 'ok' : `${r.code}${r.n ? `:${r.n}` : ''}`;
  };

  it('accepts the template and patterns in removals', () => {
    expect(code(ACTIONS_TEMPLATE)).toBe('ok');
    expect(code('{"actions":[{"remove":{"index":"logs-*","alias":"x*"}}]}')).toBe('ok');
    expect(code('{"actions":[{"add":{"indices":["a","b"],"aliases":["x","y"]}}]}')).toBe('ok');
  });

  it('names the first problem', () => {
    expect(code('  ')).toBe('empty');
    expect(code('{')).toBe('json');
    expect(code('[]')).toBe('shape');
    expect(code('{"actions":{}}')).toBe('shape');
    expect(code('{"actions":[]}')).toBe('no_actions');
    expect(code('{"actions":[{"add":{"index":"i","alias":"a"}},{}]}')).toBe('one_key:2');
    expect(code('{"actions":[{"add":{"index":"i","alias":"a"},"remove":{}}]}')).toBe('one_key:1');
    expect(code('{"actions":[{"remove_index":{"index":"i"}}]}')).toBe('remove_index:1');
    expect(code('{"actions":[{"drop":{}}]}')).toBe('unknown_action:1');
    expect(code('{"actions":[{"add":"x"}]}')).toBe('shape:1');
    expect(code('{"actions":[{"add":{"index":"i"}}]}')).toBe('bad_name:1');
    expect(code('{"actions":[{"add":{"index":"i","alias":"Up"}}]}')).toBe('bad_name:1');
    expect(code('{"actions":[{"add":{"index":"i","alias":"a*"}}]}')).toBe('bad_name:1');
    expect(code('{"actions":[{"add":{"index":"i","alias":5}}]}')).toBe('bad_name:1');
  });

  it('allows 100 actions and not 101', () => {
    const one = '{"remove":{"index":"i","alias":"a"}}';
    const make = (n: number) => `{"actions":[${Array(n).fill(one).join(',')}]}`;
    expect(code(make(MAX_ACTIONS))).toBe('ok');
    expect(code(make(MAX_ACTIONS + 1))).toBe('too_many');
  });
});

describe('error text', () => {
  it('shows the words of Elasticsearch verbatim', () => {
    const e = new ApiError('http', 500, 'envelope message', 'x', {
      es: { status: 500, type: 'illegal_state_exception', reason: 'alias [a] has more than one write index [x,y]', privilege: null },
    });
    expect(aliasErrorText(e)).toBe('illegal_state_exception: alias [a] has more than one write index [x,y]');
    expect(aliasErrorText(new ApiError('http', 400, 'bad request text'))).toBe('bad request text');
    expect(aliasErrorText(new Error('boom'))).toBe('boom');
    expect(aliasErrorText('plain')).toBe('plain');
  });
});
