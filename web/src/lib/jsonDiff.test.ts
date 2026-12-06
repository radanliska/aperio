import { describe, expect, it } from 'vitest';
import { changedSummary, countChangedFields, diffJson, diffLines, foldDiff, prettyJson } from './jsonDiff';

const text = (lines: ReturnType<typeof diffLines>, kind: string) => lines.filter((l) => l.kind === kind).map((l) => l.text);

describe('diffLines', () => {
  it('reports no change for equal texts', () => {
    const d = diffLines('a\nb', 'a\nb');
    expect(d.every((l) => l.kind === 'same')).toBe(true);
  });

  it('marks a changed line as removed then added', () => {
    const d = diffLines('{\n  "a": 1,\n  "b": 2\n}', '{\n  "a": 1,\n  "b": 3\n}');
    expect(text(d, 'del')).toEqual(['  "b": 2']);
    expect(text(d, 'add')).toEqual(['  "b": 3']);
    expect(d.filter((l) => l.kind === 'same')).toHaveLength(3);
  });

  it('finds insertions and deletions in the middle', () => {
    const a = ['1', '2', '3', '4', '5', '6'].join('\n');
    const b = ['1', '2', 'x', '3', '5', '6'].join('\n');
    const d = diffLines(a, b);
    expect(text(d, 'add')).toEqual(['x']);
    expect(text(d, 'del')).toEqual(['4']);
    // Rebuilding both sides from the diff gives the inputs back.
    expect(d.filter((l) => l.kind !== 'add').map((l) => l.text).join('\n')).toBe(a);
    expect(d.filter((l) => l.kind !== 'del').map((l) => l.text).join('\n')).toBe(b);
  });

  it('reconstructs both sides for a scrambled pair', () => {
    const a = Array.from({ length: 60 }, (_, i) => `l${i}`);
    const b = a.filter((_, i) => i % 7 !== 0).concat(['tail', 'more']).reverse().slice(3);
    const d = diffLines(a.join('\n'), b.join('\n'));
    expect(d.filter((l) => l.kind !== 'add').map((l) => l.text)).toEqual(a);
    expect(d.filter((l) => l.kind !== 'del').map((l) => l.text)).toEqual(b);
  });
});

describe('foldDiff', () => {
  const same = (n: number) => Array.from({ length: n }, (_, i) => ({ kind: 'same' as const, text: `s${i}` }));

  it('does not fold a run of up to 6 lines', () => {
    const parts = foldDiff([{ kind: 'add', text: 'x' }, ...same(6), { kind: 'del', text: 'y' }]);
    expect(parts.some((p) => p.type === 'fold')).toBe(false);
  });

  it('folds a longer run and keeps two lines of context next to the changes', () => {
    const parts = foldDiff([{ kind: 'add', text: 'x' }, ...same(10), { kind: 'del', text: 'y' }]);
    const fold = parts.find((p) => p.type === 'fold');
    expect(fold?.type === 'fold' && fold.lines.length).toBe(6);
    expect(parts.filter((p) => p.type === 'line')).toHaveLength(2 + 4);
  });

  it('folds the whole unchanged start without context before it', () => {
    const parts = foldDiff([...same(9), { kind: 'add', text: 'x' }]);
    expect(parts[0]?.type).toBe('fold');
    const fold = parts[0];
    expect(fold?.type === 'fold' && fold.lines.length).toBe(7);
  });
});

describe('diffJson', () => {
  const before = { name: 'a', tags: ['x', 'y'], n: 1 };

  it('counts changed top-level fields', () => {
    expect(countChangedFields(before, { name: 'a', tags: ['x', 'y'], n: 1 })).toBe(0);
    expect(countChangedFields(before, { name: 'b', tags: ['x'], n: 1, extra: true })).toBe(3);
    expect(countChangedFields(before, { n: 1 })).toBe(2);
  });

  it('is unchanged for the same document with another key spacing', () => {
    const d = diffJson(before, JSON.parse(JSON.stringify(before)));
    expect(d.changed).toBe(false);
    expect(d.fieldsChanged).toBe(0);
  });

  it('shows the pretty printed change', () => {
    const d = diffJson(before, { ...before, n: 2 });
    expect(d.changed).toBe(true);
    expect(d.added).toBe(1);
    expect(d.removed).toBe(1);
    expect(d.fieldsChanged).toBe(1);
    expect(prettyJson(before).split('\n')[0]).toBe('{');
  });

  it('words the summary', () => {
    expect(changedSummary(1)).toBe('1 field changed');
    expect(changedSummary(3)).toBe('3 fields changed');
  });
});
