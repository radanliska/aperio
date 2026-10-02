import { describe, expect, it } from 'vitest';
import { lintJson, lintNdjson, lintText, positionOf, prettyJson } from './jsonlint';

describe('positionOf', () => {
  it('counts lines and columns from 1', () => {
    expect(positionOf('abc', 0)).toEqual({ line: 1, column: 1 });
    expect(positionOf('abc', 2)).toEqual({ line: 1, column: 3 });
    expect(positionOf('a\nbc', 2)).toEqual({ line: 2, column: 1 });
    expect(positionOf('a\nbc\n', 3)).toEqual({ line: 2, column: 2 });
    expect(positionOf('a\nbc\n', 5)).toEqual({ line: 3, column: 1 });
    expect(positionOf('a\r\nb', 3)).toEqual({ line: 2, column: 1 });
  });
  it('clamps an offset past the end', () => {
    expect(positionOf('ab', 99)).toEqual({ line: 1, column: 3 });
    expect(positionOf('', 5)).toEqual({ line: 1, column: 1 });
    expect(positionOf('ab', -3)).toEqual({ line: 1, column: 1 });
  });
});

describe('lintJson, valid documents', () => {
  const valid = [
    '{}',
    '[]',
    '0',
    '-0',
    '1.5e+10',
    '-12.5E-3',
    '"text"',
    'true',
    'false',
    'null',
    '  {"a": [1, 2, {"b": null}], "c": "\\u00e9\\n\\"q\\""}  ',
    '{\n  "query": {\n    "match_all": {}\n  }\n}\n',
    '{"a":1,"a":2}',
    '"\u{1F600}"',
    '[[[[[[[[[[1]]]]]]]]]]',
  ];
  for (const text of valid) {
    it(`accepts ${JSON.stringify(text).slice(0, 40)}`, () => {
      const r = lintJson(text);
      expect(r.ok).toBe(true);
      expect(r.empty).toBe(false);
      expect(r.offset).toBe(-1);
      expect(r.message).toBe('');
    });
  }
  it('treats blank text as ok and empty', () => {
    for (const text of ['', '   ', '\n\t \r\n']) {
      const r = lintJson(text);
      expect(r.ok).toBe(true);
      expect(r.empty).toBe(true);
    }
  });
});

describe('lintJson, errors with their position', () => {
  // [text, line, column, a word the message must contain]
  const cases: [string, number, number, string][] = [
    ['{', 1, 2, 'unclosed'],
    ['[', 1, 2, 'unclosed'],
    ['{"a":', 1, 6, 'ends'],
    ['{"a":1', 1, 7, 'unclosed'],
    ['{"a":1,}', 1, 8, 'trailing comma'],
    ['[1,]', 1, 4, 'trailing comma'],
    ['{"a":1 "b":2}', 1, 8, "Expected ','"],
    ['[1 2]', 1, 4, "Expected ','"],
    ['{"a" 1}', 1, 6, "Expected ':'"],
    ['{a:1}', 1, 2, 'double quotes'],
    ["{'a':1}", 1, 2, 'double quotes'],
    ['{"a":\'x\'}', 1, 6, 'single quote'],
    ['{"a":1}}', 1, 8, 'after the end'],
    ['{"a":1} x', 1, 9, 'after the end'],
    ['[1,2', 1, 5, 'unclosed'],
    ['{"a": tru}', 1, 7, 'tru'],
    ['{"a": True}', 1, 7, 'True'],
    ['{"a": undefined}', 1, 7, 'undefined'],
    ['{"a": NaN}', 1, 7, 'NaN'],
    ['{"a": 01}', 1, 8, "after the property value"],
    ['{"a": .5}', 1, 7, 'digits before'],
    ['{"a": 1.}', 1, 8, 'digits after'],
    ['{"a": 1e}', 1, 8, 'exponent'],
    ['{"a": -}', 1, 7, "'-'"],
    ['{"a": +1}', 1, 7, 'Expected a value'],
    ['{"a": "x}', 1, 7, 'not closed'],
    ['{"a": "x\ny"}', 1, 9, 'line break'],
    ['{"a": "\\q"}', 1, 8, 'escape'],
    ['{"a": "\\u12"}', 1, 8, 'hexadecimal'],
    ['// c\n{}', 1, 1, 'comment'],
    ['{"a": 1, // c\n"b": 2}', 1, 10, 'comment'],
    ['{"a": 1,\n  "b": [1, 2,\n  ]\n}', 3, 3, 'trailing comma'],
    ['{\n  "a": 1\n  "b": 2\n}', 3, 3, "Expected ','"],
    ['\n\n  }', 3, 3, 'Expected a value'],
    ['{"a":1}\n{"b":2}', 2, 1, 'after the end'],
    [',', 1, 1, 'Expected a value'],
    [':', 1, 1, 'Expected a value'],
    ['{"a":1,,"b":2}', 1, 8, 'double quotes'],
    ['[,1]', 1, 2, 'Expected a value'],
    ['"abc', 1, 1, 'not closed'],
    ['{"a": "x" "b": 1}', 1, 11, "Expected ','"],
    ['{\n\u00a0\u00a0"a": 1}', 2, 1, 'non-standard space (U+00A0)'],
    ['{"a":\u20281}', 1, 6, 'U+2028'],
  ];
  for (const [text, line, column, word] of cases) {
    it(`${JSON.stringify(text)} -> ${line}:${column}`, () => {
      const r = lintJson(text);
      expect(r.ok).toBe(false);
      expect(r.empty).toBe(false);
      expect([r.line, r.column]).toEqual([line, column]);
      expect(r.message.toLowerCase()).toContain(word.toLowerCase());
      expect(r.offset).toBeGreaterThanOrEqual(0);
      expect(r.offset).toBeLessThanOrEqual(text.length);
      expect(positionOf(text, r.offset)).toEqual({ line: r.line, column: r.column });
    });
  }

  it('agrees with JSON.parse on a corpus of mutations of a valid document', () => {
    const base = '{"a":[1,2.5,{"b":null,"c":"x\\ny"}],"d":true,"e":{"f":-1e3}}';
    let disagreements = 0;
    for (let i = 0; i < base.length; i++) {
      for (const edit of [base.slice(0, i) + base.slice(i + 1), base.slice(0, i) + '#' + base.slice(i), base.slice(0, i) + ','+ base.slice(i)]) {
        let engineOk = true;
        try {
          JSON.parse(edit);
        } catch {
          engineOk = false;
        }
        if (lintJson(edit).ok !== engineOk) disagreements++;
        const r = lintJson(edit);
        if (!r.ok) expect(r.offset).toBeLessThanOrEqual(edit.length);
      }
    }
    expect(disagreements).toBe(0);
  });

  it('survives a deeply nested document without overflowing the stack', () => {
    const deep = '['.repeat(200_000);
    const r = lintJson(deep);
    expect(r.ok).toBe(false);
    expect(r.message).toContain('unclosed');
    expect(r.column).toBe(200_001);
    // Valid depth that JSON.parse accepts.
    expect(lintJson('['.repeat(2000) + ']'.repeat(2000)).ok).toBe(true);
  });

  it('is quick on a large valid document and on a large invalid one', () => {
    const rows = Array.from({ length: 50_000 }, (_, i) => `{"id":${i},"name":"item ${i}"}`);
    const good = `[${rows.join(',')}]`;
    const bad = `[${rows.join(',')},]`;
    const t0 = performance.now();
    expect(lintJson(good).ok).toBe(true);
    const r = lintJson(bad);
    expect(r.ok).toBe(false);
    expect(r.offset).toBe(bad.length - 1);
    expect(performance.now() - t0).toBeLessThan(2000);
  });
});

describe('lintNdjson', () => {
  it('accepts one JSON value per line, blank lines, CRLF, and a missing final newline', () => {
    expect(lintNdjson('{"index":{}}\n{"a":1}\n').ok).toBe(true);
    expect(lintNdjson('{"index":{}}\n{"a":1}').ok).toBe(true);
    expect(lintNdjson('{}\r\n{"a":1}\r\n').ok).toBe(true);
    expect(lintNdjson('{}\n\n   \n{}\n').ok).toBe(true);
    expect(lintNdjson('1\n"x"\n[1]\nnull').ok).toBe(true);
  });
  it('treats blank text as ok and empty', () => {
    for (const text of ['', '\n\n', '  \r\n  ']) {
      const r = lintNdjson(text);
      expect([r.ok, r.empty]).toEqual([true, true]);
    }
  });
  it('names the line and column of the first bad line in the whole text', () => {
    const r = lintNdjson('{"index":{}}\n{"a":1,}\n{"b":2}\n');
    expect(r.ok).toBe(false);
    expect([r.line, r.column]).toEqual([2, 8]);
    expect(r.message).toContain('trailing comma');
    expect(r.offset).toBe('{"index":{}}\n'.length + 7);
  });
  it('counts blank lines when it numbers the lines', () => {
    const r = lintNdjson('{}\n\n\n{"a" 1}\n');
    expect([r.line, r.column]).toEqual([4, 6]);
  });
  it('reports a pretty-printed document as an error on its first line', () => {
    const r = lintNdjson('{\n  "a": 1\n}\n');
    expect(r.ok).toBe(false);
    expect(r.line).toBe(1);
    expect(r.message).toContain('unclosed');
  });
  it('handles a CRLF text with an error on a later line', () => {
    const r = lintNdjson('{}\r\n{"a": x}\r\n');
    expect([r.line, r.column]).toEqual([2, 7]);
  });
});

describe('lintText and prettyJson', () => {
  it('picks the validator by mode', () => {
    expect(lintText('{', 'json').ok).toBe(false);
    expect(lintText('{', 'ndjson').ok).toBe(false);
    expect(lintText('{', 'text').ok).toBe(true);
    expect(lintText('', 'text').empty).toBe(true);
    expect(lintText('{}\n{}', 'json').ok).toBe(false);
    expect(lintText('{}\n{}', 'ndjson').ok).toBe(true);
  });
  it('pretty-prints one document and leaves everything else alone', () => {
    expect(prettyJson('{"a":[1,2]}')).toBe('{\n  "a": [\n    1,\n    2\n  ]\n}');
    expect(prettyJson('index health\nfoo green')).toBe('index health\nfoo green');
    expect(prettyJson('')).toBe('');
    expect(prettyJson('{"a":')).toBe('{"a":');
  });
});
