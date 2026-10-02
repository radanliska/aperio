/**
 * Validation of JSON and newline-delimited JSON (NDJSON) with the position of the first error.
 * Pure functions, no DOM: the JSON editor shows the result, other code can use it to block a send.
 *
 * How it works. `JSON.parse` is the judge of validity (it is exact and fast). When it fails, a small
 * scanner below finds WHERE and WHY, so the position and the wording are the same in every browser
 * (the messages and positions of `JSON.parse` differ between Chrome, Firefox, and Safari, and Safari
 * gives no position at all). If the scanner finds nothing where `JSON.parse` fails (it should not
 * happen), the position `JSON.parse` reports is used, and failing that the end of the text.
 *
 * Positions are 1-based; a column counts UTF-16 code units from the start of the line (a tab is one).
 */

export type LintMode = 'json' | 'ndjson' | 'text';

export interface LintResult {
  ok: boolean;
  /** True when the text is empty or only whitespace (then `ok` is true: whether an empty value is allowed is the caller's call). */
  empty: boolean;
  /** 1-based line of the first error; 0 when `ok`. */
  line: number;
  /** 1-based column of the first error; 0 when `ok`. */
  column: number;
  /** 0-based offset of the first error in the whole text; -1 when `ok`. */
  offset: number;
  /** What is wrong, without the position (the caller adds "line L, column C"); empty when `ok`. */
  message: string;
}

const OK: LintResult = { ok: true, empty: false, line: 0, column: 0, offset: -1, message: '' };
const EMPTY: LintResult = { ...OK, empty: true };

/** 1-based line and column of `offset` in `text`. An offset past the end is the end. */
export function positionOf(text: string, offset: number): { line: number; column: number } {
  const end = Math.max(0, Math.min(offset, text.length));
  let line = 1;
  let lineStart = 0;
  for (let i = text.indexOf('\n'); i !== -1 && i < end; i = text.indexOf('\n', i + 1)) {
    line++;
    lineStart = i + 1;
  }
  return { line, column: end - lineStart + 1 };
}

function fail(text: string, offset: number, message: string): LintResult {
  const { line, column } = positionOf(text, offset);
  return { ok: false, empty: false, line, column, offset: Math.min(offset, text.length), message };
}

const WS = new Set([' ', '\t', '\n', '\r']);

function describe(ch: string | undefined): string {
  if (ch === undefined) return 'the end of the text';
  if (ch === "'") return "a single quote (JSON needs double quotes)";
  if (ch === '/') return 'a comment (JSON has no comments)';
  const code = ch.charCodeAt(0);
  // Pasted text often holds a non-breaking space that looks like a normal one.
  if (/\s/.test(ch)) return `a non-standard space (U+${code.toString(16).toUpperCase().padStart(4, '0')}): replace it with a normal space`;
  if (code < 0x20) return `control character U+${code.toString(16).toUpperCase().padStart(4, '0')}`;
  return `'${ch}'`;
}

/** Position and reason of the first syntax error, or null when the scanner finds none. Iterative: nesting depth cannot overflow the stack. */
function scan(text: string): { offset: number; message: string } | null {
  const n = text.length;
  let i = 0;
  // One entry per open container: true = object, false = array.
  const stack: boolean[] = [];
  // What may come next.
  type Expect = 'value' | 'value-or-close' | 'key' | 'key-or-close' | 'colon' | 'comma-or-close' | 'done';
  let expect: Expect = 'value';

  const skipWs = () => {
    while (i < n && WS.has(text[i]!)) i++;
  };
  const err = (offset: number, message: string) => ({ offset, message });

  const afterValue = (): Expect => (stack.length === 0 ? 'done' : 'comma-or-close');

  while (true) {
    skipWs();
    if (i >= n) {
      if (expect === 'done') return null;
      if (stack.length > 0) {
        return err(n, `The text ends inside an unclosed ${stack[stack.length - 1] ? "'{'" : "'['"}`);
      }
      return err(n, 'The text ends where a value is expected');
    }
    const ch = text[i]!;
    switch (expect) {
      case 'done':
        return err(i, `Unexpected ${describe(ch)} after the end of the JSON value`);
      case 'key':
      case 'key-or-close':
        if (ch === '}' && expect === 'key-or-close') {
          stack.pop();
          i++;
          expect = afterValue();
          continue;
        }
        if (ch === '}') return err(i, "A trailing comma is not allowed: expected a property name before '}'");
        if (ch !== '"') return err(i, `Expected a property name in double quotes, found ${describe(ch)}`);
        {
          const bad = scanString(text, i);
          if (typeof bad !== 'number') return bad;
          i = bad;
        }
        expect = 'colon';
        continue;
      case 'colon':
        if (ch !== ':') return err(i, `Expected ':' after the property name, found ${describe(ch)}`);
        i++;
        expect = 'value';
        continue;
      case 'comma-or-close': {
        const inObject = stack[stack.length - 1]!;
        if (ch === ',') {
          i++;
          expect = inObject ? 'key' : 'value';
          continue;
        }
        if (ch === (inObject ? '}' : ']')) {
          stack.pop();
          i++;
          expect = afterValue();
          continue;
        }
        return err(
          i,
          inObject
            ? `Expected ',' or '}' after the property value, found ${describe(ch)}`
            : `Expected ',' or ']' after the array element, found ${describe(ch)}`,
        );
      }
      case 'value':
      case 'value-or-close': {
        if (ch === ']' && expect === 'value-or-close') {
          stack.pop();
          i++;
          expect = afterValue();
          continue;
        }
        if (ch === ']') return err(i, "A trailing comma is not allowed: expected a value before ']'");
        if (ch === '{') {
          stack.push(true);
          i++;
          expect = 'key-or-close';
          continue;
        }
        if (ch === '[') {
          stack.push(false);
          i++;
          expect = 'value-or-close';
          continue;
        }
        if (ch === '"') {
          const bad = scanString(text, i);
          if (typeof bad !== 'number') return bad;
          i = bad;
          expect = afterValue();
          continue;
        }
        const literal = /^(?:true|false|null)/.exec(text.slice(i, i + 5));
        if (literal) {
          i += literal[0].length;
          expect = afterValue();
          continue;
        }
        if (ch === '-' || ch === '.' || (ch >= '0' && ch <= '9')) {
          const bad = scanNumber(text, i);
          if (typeof bad !== 'number') return bad;
          i = bad;
          expect = afterValue();
          continue;
        }
        if (/^[A-Za-z]/.test(ch)) {
          const word = /^[A-Za-z_$][\w$]*/.exec(text.slice(i, i + 20))?.[0] ?? ch;
          return err(i, `Unexpected word '${word}': only true, false, and null are allowed`);
        }
        return err(i, `Expected a value, found ${describe(ch)}`);
      }
    }
  }
}

/** Index after the string that starts at `start`, or the error. */
function scanString(text: string, start: number): number | { offset: number; message: string } {
  let i = start + 1;
  while (i < text.length) {
    const ch = text[i]!;
    if (ch === '"') return i + 1;
    if (ch === '\\') {
      const esc = text[i + 1];
      if (esc === undefined) break;
      if (esc === 'u') {
        if (!/^[0-9a-fA-F]{4}$/.test(text.slice(i + 2, i + 6))) {
          return { offset: i, message: "A \\u escape needs four hexadecimal digits" };
        }
        i += 6;
        continue;
      }
      if (!'"\\/bfnrt'.includes(esc)) {
        return { offset: i, message: `Unknown escape '\\${esc}' in a string` };
      }
      i += 2;
      continue;
    }
    if (ch.charCodeAt(0) < 0x20) {
      return { offset: i, message: 'A line break or control character inside a string must be escaped (\\n, \\t, ...)' };
    }
    i++;
  }
  return { offset: start, message: 'This string is not closed (missing closing double quote)' };
}

/** Index after the number that starts at `start`, or the error. */
function scanNumber(text: string, start: number): number | { offset: number; message: string } {
  const m = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(text.slice(start, start + 400));
  if (m && m[0] !== '-') {
    const end = start + m[0].length;
    const next = text[end];
    if (next === '.') return { offset: end, message: 'A decimal point needs digits after it' };
    if (next === 'e' || next === 'E') return { offset: end, message: 'An exponent needs digits' };
    // A leading zero is only valid as a lone 0 (`01` is not JSON): the match stops after the 0 and
    // the next character is then reported by the caller as unexpected.
    return end;
  }
  const rest = text.slice(start, start + 12);
  if (/^-?\./.test(rest)) return { offset: start, message: 'A number needs digits before the decimal point' };
  return { offset: start, message: "A '-' must be followed by a digit" };
}

/** The position `JSON.parse` names in its error message, in whichever form the engine uses. */
function enginePosition(text: string, error: unknown): number | null {
  const message = error instanceof Error ? error.message : String(error);
  const pos = /position (\d+)/.exec(message);
  if (pos) return Number(pos[1]);
  const lc = /line (\d+) column (\d+)/.exec(message);
  if (lc) {
    const line = Number(lc[1]);
    const column = Number(lc[2]);
    let offset = 0;
    for (let l = 1; l < line; l++) {
      const nl = text.indexOf('\n', offset);
      if (nl === -1) return null;
      offset = nl + 1;
    }
    return offset + column - 1;
  }
  return null;
}

/** Validates one JSON document. Blank text is `ok` with `empty: true`. */
export function lintJson(text: string): LintResult {
  if (text.trim() === '') return EMPTY;
  try {
    JSON.parse(text);
    return OK;
  } catch (error) {
    const found = scan(text);
    if (found) return fail(text, found.offset, found.message);
    return fail(text, enginePosition(text, error) ?? text.length, 'This is not valid JSON');
  }
}

/** Validates NDJSON: every non-blank line must be one JSON value. The error carries the position in the whole text (so its `line` is the line of the document). */
export function lintNdjson(text: string): LintResult {
  let offset = 0;
  let any = false;
  while (offset <= text.length) {
    const nl = text.indexOf('\n', offset);
    const end = nl === -1 ? text.length : nl;
    // A "\r" before the "\n" belongs to the line break.
    const stop = end > offset && text[end - 1] === '\r' ? end - 1 : end;
    const line = text.slice(offset, stop);
    if (line.trim() !== '') {
      any = true;
      const result = lintJson(line);
      if (!result.ok) return fail(text, offset + result.offset, result.message);
    }
    if (nl === -1) break;
    offset = nl + 1;
  }
  return any ? OK : EMPTY;
}

/** Validates by mode; `text` mode accepts everything. */
export function lintText(text: string, mode: LintMode): LintResult {
  if (mode === 'json') return lintJson(text);
  if (mode === 'ndjson') return lintNdjson(text);
  return text.trim() === '' ? EMPTY : OK;
}

/**
 * Pretty-prints `text` when it is one JSON document (2 spaces); anything else comes back
 * unchanged. Large documents are formatted too: the cost is one parse and one stringify.
 */
export function prettyJson(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}
