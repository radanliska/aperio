import { describe, expect, it } from 'vitest';
import type { AnalysisToken } from '../api-types/AnalysisToken';
import {
  addTag,
  analyzerChoice,
  applyExample,
  buildRequest,
  defaultAnalysisForm,
  EXAMPLES,
  finalTokens,
  formProblem,
  setAnalyzerChoice,
  sourceSegments,
  stageDiff,
} from './analysis';

const tok = (token: string, position: number, start: number, end: number): AnalysisToken => ({
  token,
  position,
  start_offset: start,
  end_offset: end,
  type: 'word',
});

describe('buildRequest', () => {
  it('sends only what the mode uses', () => {
    const f = { ...defaultAnalysisForm(), text: 'Hello', tokenizer: 'whitespace', filters: ['lowercase'] };
    expect(buildRequest(f)).toEqual({ text: 'Hello', analyzer: 'standard' });
    expect(buildRequest({ ...f, mode: 'custom', charFilters: ['html_strip'], explain: true })).toEqual({
      text: 'Hello',
      tokenizer: 'whitespace',
      filter: ['lowercase'],
      char_filter: ['html_strip'],
      explain: true,
    });
    expect(buildRequest({ ...f, mode: 'field', index: ' logs-1 ', field: 'message' })).toEqual({
      text: 'Hello',
      index: 'logs-1',
      field: 'message',
    });
  });

  it('prefers a normalizer over an analyzer and omits empty lists', () => {
    const f = { ...defaultAnalysisForm(), text: 'x', index: 'i', normalizer: 'lower' };
    expect(buildRequest(f)).toEqual({ text: 'x', index: 'i', normalizer: 'lower' });
    const c = { ...defaultAnalysisForm(), text: 'x', mode: 'custom' as const, tokenizer: '' };
    expect(buildRequest(c)).toEqual({ text: 'x' });
  });
});

describe('formProblem', () => {
  it('names what is missing', () => {
    const f = defaultAnalysisForm();
    expect(formProblem(f)).toBe('text');
    f.text = 'a';
    expect(formProblem(f)).toBeNull();
    f.mode = 'field';
    expect(formProblem(f)).toBe('index');
    f.index = 'i';
    expect(formProblem(f)).toBe('field');
    f.field = 'f';
    expect(formProblem(f)).toBeNull();
    f.text = 'é'.repeat(40_000);
    expect(formProblem(f)).toBe('textTooLarge');
    expect(formProblem({ ...defaultAnalysisForm(), text: 'a', analyzer: '' })).toBe('analyzer');
  });
});

describe('the analyzer choice', () => {
  it('round-trips analyzers and normalizers', () => {
    const f = defaultAnalysisForm();
    expect(analyzerChoice(f)).toBe('a:standard');
    setAnalyzerChoice(f, 'n:lower');
    expect(f.normalizer).toBe('lower');
    expect(f.analyzer).toBe('');
    expect(analyzerChoice(f)).toBe('n:lower');
    setAnalyzerChoice(f, 'a:english');
    expect(f.normalizer).toBe('');
    expect(analyzerChoice(f)).toBe('a:english');
  });
});

describe('examples and tags', () => {
  it('fills the form and the text', () => {
    for (const e of EXAMPLES) {
      const f = applyExample({ ...defaultAnalysisForm(), index: 'old', text: 'old' }, e);
      expect(f.index).toBe('');
      expect(f.text).toBe(e.text);
      expect(formProblem(f)).toBeNull();
    }
    const custom = applyExample(defaultAnalysisForm(), EXAMPLES.find((e) => e.id === 'custom')!);
    expect(custom.mode).toBe('custom');
    expect(custom.filters).toEqual(['lowercase', 'asciifolding']);
  });

  it('adds tags once and ignores blanks', () => {
    expect(addTag(['a'], ' b ')).toEqual(['a', 'b']);
    expect(addTag(['a'], 'a')).toEqual(['a']);
    expect(addTag(['a'], '  ')).toEqual(['a']);
  });
});

describe('sourceSegments', () => {
  const text = 'The Quick fox';
  const tokens = [tok('the', 0, 0, 3), tok('quick', 1, 4, 9), tok('fox', 2, 10, 13)];

  it('marks covered runs and the active token', () => {
    const s = sourceSegments(text, tokens, tokens[1]!);
    expect(s.map((x) => x.text)).toEqual(['The', ' ', 'Quick', ' ', 'fox']);
    expect(s.map((x) => x.covered)).toEqual([true, false, true, false, true]);
    expect(s.map((x) => x.active)).toEqual([false, false, true, false, false]);
    expect(s.map((x) => x.text).join('')).toBe(text);
  });

  it('handles no active token, overlaps, empty spans and offsets past the end', () => {
    expect(sourceSegments(text, tokens, null).some((x) => x.active)).toBe(false);
    const overlap = sourceSegments('abcdef', [tok('abcd', 0, 0, 4), tok('cdef', 0, 2, 6)], tok('abcd', 0, 0, 4));
    expect(overlap.map((x) => x.text)).toEqual(['ab', 'cd', 'ef']);
    expect(overlap.map((x) => x.active)).toEqual([true, true, false]);
    const odd = sourceSegments('abc', [tok('x', 0, 1, 1), tok('y', 1, 2, 99)], tok('x', 0, 1, 1));
    expect(odd.every((x) => !x.active)).toBe(true);
    expect(odd.map((x) => x.text).join('')).toBe('abc');
    expect(sourceSegments('', [], null)).toEqual([]);
  });

  it('counts UTF-16 units like the server', () => {
    const emoji = '\u{1F600} ab';
    const s = sourceSegments(emoji, [tok('ab', 0, 3, 5)], tok('ab', 0, 3, 5));
    expect(s.filter((x) => x.active).map((x) => x.text)).toEqual(['ab']);
  });
});

describe('stageDiff', () => {
  it('marks changed, added, and removed tokens', () => {
    const before = [tok('The', 0, 0, 3), tok('Café', 1, 4, 8)];
    const lowered = stageDiff(before, [tok('the', 0, 0, 3), tok('café', 1, 4, 8)]);
    expect(lowered.tokens.map((t) => t.status)).toEqual(['changed', 'changed']);
    expect(lowered.tokens[0]!.from).toBe('The');
    expect(lowered.removed).toEqual([]);
    const stopped = stageDiff(lowered.tokens.map((t) => t.token), [tok('café', 1, 4, 8)]);
    expect(stopped.tokens[0]!.status).toBe('same');
    expect(stopped.removed.map((t) => t.token)).toEqual(['the']);
    const synonyms = stageDiff([tok('fast', 0, 0, 4)], [tok('fast', 0, 0, 4), tok('quick', 0, 0, 4)]);
    expect(synonyms.tokens.map((t) => t.status)).toEqual(['same', 'added']);
    const added = stageDiff([], [tok('a', 0, 0, 1)]);
    expect(added.tokens[0]!.status).toBe('added');
  });
});

describe('finalTokens', () => {
  it('takes the last stage', () => {
    const a = [tok('a', 0, 0, 1)];
    const b = [tok('b', 0, 0, 1)];
    expect(finalTokens({ tokenizer: { tokens: a }, token_filters: [{ tokens: b }] })).toBe(b);
    expect(finalTokens({ tokenizer: { tokens: a }, token_filters: [] })).toBe(a);
    expect(finalTokens({ analyzer: { tokens: b }, token_filters: [] })).toBe(b);
    expect(finalTokens({ token_filters: [] })).toEqual([]);
  });
});
