/**
 * A line diff of two JSON documents for the confirmation of an edit (ARCHITECTURE 5.38). Both sides
 * are pretty-printed with two-space indentation (the "before" keeps the key order Elasticsearch
 * returned), then compared line by line. Pure functions, no DOM.
 */

export type DiffKind = 'same' | 'add' | 'del';

export interface DiffLine {
  kind: DiffKind;
  text: string;
}

/** A piece of the folded diff: a visible line, or a block of unchanged lines that is hidden. */
export type DiffPart = { type: 'line'; line: DiffLine } | { type: 'fold'; lines: DiffLine[] };

/** Unchanged runs longer than this are folded. */
export const FOLD_OVER = 6;
/** Unchanged lines kept next to a change when a run is folded. */
export const CONTEXT = 2;
/** The edit distance Myers' search gives up at (a bigger change is shown as removed plus added). */
const MAX_EDIT_DISTANCE = 1500;

export function prettyJson(value: unknown): string {
  return JSON.stringify(value, null, 2);
}

/** Myers' O(ND) diff of two line lists, or null when the edit distance is above the cap. */
function myers(a: string[], b: string[]): DiffLine[] | null {
  const n = a.length;
  const m = b.length;
  const max = Math.min(n + m, MAX_EDIT_DISTANCE);
  const offset = max + 1;
  let v = new Int32Array(2 * max + 3);
  const trace: Int32Array[] = [];
  let found = -1;
  for (let d = 0; d <= max && found < 0; d++) {
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      let x: number;
      if (k === -d || (k !== d && (v[offset + k - 1] ?? 0) < (v[offset + k + 1] ?? 0))) x = v[offset + k + 1] ?? 0;
      else x = (v[offset + k - 1] ?? 0) + 1;
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) {
        x++;
        y++;
      }
      v[offset + k] = x;
      if (x >= n && y >= m) {
        found = d;
        break;
      }
    }
  }
  if (found < 0) return null;
  // Walk back through the saved states to the edit script.
  const out: DiffLine[] = [];
  let x = n;
  let y = m;
  for (let d = found; d > 0; d--) {
    const prev = trace[d] as Int32Array; // the state before round d (saved at its start)
    const k = x - y;
    const down = k === -d || (k !== d && (prev[offset + k - 1] ?? 0) < (prev[offset + k + 1] ?? 0));
    const prevK = down ? k + 1 : k - 1;
    const prevX = prev[offset + prevK] ?? 0;
    const prevY = prevX - prevK;
    while (x > prevX && y > prevY) {
      x--;
      y--;
      out.push({ kind: 'same', text: a[x] as string });
    }
    if (down) {
      y--;
      out.push({ kind: 'add', text: b[y] as string });
    } else {
      x--;
      out.push({ kind: 'del', text: a[x] as string });
    }
  }
  while (x > 0 && y > 0) {
    x--;
    y--;
    out.push({ kind: 'same', text: a[x] as string });
  }
  return out.reverse();
}

/** The line diff of two texts (removed lines before added ones inside a changed block). */
export function diffLines(before: string, after: string): DiffLine[] {
  const a = before.split('\n');
  const b = after.split('\n');
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const head = a.slice(0, start).map((text): DiffLine => ({ kind: 'same', text }));
  const tail = a.slice(endA).map((text): DiffLine => ({ kind: 'same', text }));
  const midA = a.slice(start, endA);
  const midB = b.slice(start, endB);
  const mid =
    midA.length === 0 || midB.length === 0
      ? null
      : myers(midA, midB);
  const middle: DiffLine[] =
    mid ?? [
      ...midA.map((text): DiffLine => ({ kind: 'del', text })),
      ...midB.map((text): DiffLine => ({ kind: 'add', text })),
    ];
  return tidy([...head, ...middle, ...tail]);
}

/** Inside every changed block the removed lines come first, then the added ones (the order a reader expects). */
function tidy(lines: DiffLine[]): DiffLine[] {
  const out: DiffLine[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i] as DiffLine;
    if (line.kind === 'same') {
      out.push(line);
      i++;
      continue;
    }
    const del: DiffLine[] = [];
    const add: DiffLine[] = [];
    while (i < lines.length && (lines[i] as DiffLine).kind !== 'same') {
      const l = lines[i] as DiffLine;
      (l.kind === 'del' ? del : add).push(l);
      i++;
    }
    out.push(...del, ...add);
  }
  return out;
}

/** Folds unchanged runs of more than `FOLD_OVER` lines, keeping `CONTEXT` lines next to a change. */
export function foldDiff(lines: readonly DiffLine[], foldOver = FOLD_OVER, context = CONTEXT): DiffPart[] {
  const parts: DiffPart[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i] as DiffLine;
    if (line.kind !== 'same') {
      parts.push({ type: 'line', line });
      i++;
      continue;
    }
    let j = i;
    while (j < lines.length && (lines[j] as DiffLine).kind === 'same') j++;
    const run = lines.slice(i, j);
    if (run.length <= foldOver) {
      for (const l of run) parts.push({ type: 'line', line: l });
    } else {
      const before = i === 0 ? 0 : context;
      const after = j === lines.length ? 0 : context;
      for (const l of run.slice(0, before)) parts.push({ type: 'line', line: l });
      parts.push({ type: 'fold', lines: run.slice(before, run.length - after) });
      for (const l of run.slice(run.length - after)) parts.push({ type: 'line', line: l });
    }
    i = j;
  }
  return parts;
}

export interface JsonDiff {
  /** True when the two documents differ. */
  changed: boolean;
  parts: DiffPart[];
  added: number;
  removed: number;
  /** Top-level fields that were added, removed, or changed. */
  fieldsChanged: number;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** Number of top-level fields whose value differs (compared as JSON), including added and removed ones. */
export function countChangedFields(before: unknown, after: unknown): number {
  if (!isRecord(before) || !isRecord(after)) return JSON.stringify(before) === JSON.stringify(after) ? 0 : 1;
  const keys = new Set([...Object.keys(before), ...Object.keys(after)]);
  let n = 0;
  for (const k of keys) {
    const same = Object.prototype.hasOwnProperty.call(before, k) && Object.prototype.hasOwnProperty.call(after, k) && JSON.stringify(before[k]) === JSON.stringify(after[k]);
    if (!same) n++;
  }
  return n;
}

/** The folded line diff of two documents plus the counts for the summary line. */
export function diffJson(before: unknown, after: unknown): JsonDiff {
  const lines = diffLines(prettyJson(before), prettyJson(after));
  const added = lines.filter((l) => l.kind === 'add').length;
  const removed = lines.filter((l) => l.kind === 'del').length;
  return { changed: added + removed > 0, parts: foldDiff(lines), added, removed, fieldsChanged: countChangedFields(before, after) };
}

/** "3 fields changed" / "1 field changed". */
export function changedSummary(n: number): string {
  return `${n} ${n === 1 ? 'field' : 'fields'} changed`;
}
