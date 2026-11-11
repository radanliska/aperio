import { describe, expect, it } from 'vitest';
import {
  allowsBody,
  bodyPreview,
  bodyMode,
  buildCurl,
  confirmReason,
  CONFIRM_BODY_CHARS,
  EXAMPLES,
  isNdjsonPath,
  needsConfirmation,
  normalizeMethod,
  pathPart,
  segmentsOf,
  shellQuote,
  splitRequestLine,
  statusClass,
  warningMessages,
} from './console';
import { lintText } from './jsonlint';

describe('methods', () => {
  it('normalizes any case and refuses the rest', () => {
    expect(normalizeMethod('get')).toBe('GET');
    expect(normalizeMethod(' Delete ')).toBe('DELETE');
    for (const bad of ['', 'PATCH', 'OPTIONS', 'GET /x']) expect(normalizeMethod(bad)).toBeNull();
  });
  it('lets HEAD go without a body', () => {
    expect(allowsBody('HEAD')).toBe(false);
    for (const m of ['GET', 'POST', 'PUT', 'DELETE'] as const) expect(allowsBody(m)).toBe(true);
  });
});

describe('paths', () => {
  it('cuts the query and decodes segments once, lower-cased', () => {
    expect(pathPart('/a/b?x=1?y')).toBe('/a/b');
    expect(pathPart('/a')).toBe('/a');
    expect(segmentsOf('/Idx/_DELETE_BY_QUERY/?x=/y')).toEqual(['idx', '_delete_by_query']);
    expect(segmentsOf('/idx/%5Fdelete_by_query')).toEqual(['idx', '_delete_by_query']);
    expect(segmentsOf('/a/%zz')).toEqual(['a', '%zz']);
    expect(segmentsOf('/')).toEqual([]);
  });
  it('knows the NDJSON endpoints', () => {
    for (const p of ['/_bulk', '/idx/_bulk', '/idx/_bulk?refresh=true', '/_msearch', '/idx/_msearch', '/_msearch/template', '/idx/_msearch/template', '/_BULK/']) {
      expect(isNdjsonPath(p), p).toBe(true);
    }
    for (const p of ['/_search', '/_bulk/extra', '/_bulk_x', '/', '/idx/_doc/_bulk_not', '/_search?x=/_bulk', '/template']) {
      expect(isNdjsonPath(p), p).toBe(false);
    }
  });
});

describe('confirmation (the same rule as the server)', () => {
  const table: [Parameters<typeof confirmReason>[0], string, ReturnType<typeof confirmReason>][] = [
    ['DELETE', '/idx', 'delete'],
    ['DELETE', '/_cat', 'delete'],
    ['POST', '/idx/_delete_by_query', 'delete_by_query'],
    ['POST', '/idx/_delete_by_query?conflicts=proceed', 'delete_by_query'],
    ['GET', '/idx/_delete_by_query', 'delete_by_query'],
    ['PUT', '/_delete_by_query', 'delete_by_query'],
    ['DELETE', '/idx/_delete_by_query', 'delete_by_query'],
    ['POST', '/idx/_DELETE_BY_QUERY', 'delete_by_query'],
    ['POST', '/idx/%5Fdelete_by_query', 'delete_by_query'],
    ['POST', '/idx/_update_by_query', null],
    ['POST', '/idx/_close', null],
    ['POST', '/idx/_forcemerge', null],
    ['PUT', '/_cluster/settings', null],
    ['GET', '/_search', null],
    ['HEAD', '/idx', null],
    ['GET', '/_search?x=_delete_by_query', null],
    ['GET', '/my_delete_by_query_idx/_search', null],
  ];
  for (const [method, path, reason] of table) {
    it(`${method} ${path} -> ${reason}`, () => {
      expect(confirmReason(method, path)).toBe(reason);
      expect(needsConfirmation(method, path)).toBe(reason !== null);
    });
  }
});

describe('bodyPreview', () => {
  it('keeps short bodies and cuts long ones at the limit', () => {
    expect(bodyPreview('{}')).toEqual({ text: '{}', cut: false });
    const exact = 'x'.repeat(CONFIRM_BODY_CHARS);
    expect(bodyPreview(exact)).toEqual({ text: exact, cut: false });
    const long = 'y'.repeat(CONFIRM_BODY_CHARS + 1);
    expect(bodyPreview(long)).toEqual({ text: 'y'.repeat(CONFIRM_BODY_CHARS), cut: true });
    expect(bodyPreview('abcdef', 3)).toEqual({ text: 'abc', cut: true });
  });
});

describe('splitRequestLine', () => {
  it('splits a pasted request line', () => {
    expect(splitRequestLine('GET /_cat/indices?v')).toEqual({ method: 'GET', path: '/_cat/indices?v' });
    expect(splitRequestLine('  delete   /idx ')).toEqual({ method: 'DELETE', path: '/idx' });
    expect(splitRequestLine('/_cat/indices')).toEqual({ method: null, path: '/_cat/indices' });
    expect(splitRequestLine('PATCH /x')).toEqual({ method: null, path: 'PATCH /x' });
    expect(splitRequestLine('GET')).toEqual({ method: null, path: 'GET' });
  });
});

describe('statusClass', () => {
  it('classifies by hundreds', () => {
    expect([200, 204, 299].map(statusClass)).toEqual(['ok', 'ok', 'ok']);
    expect([301, 302].map(statusClass)).toEqual(['redirect', 'redirect']);
    expect([400, 404, 429].map(statusClass)).toEqual(['client', 'client', 'client']);
    expect([500, 503].map(statusClass)).toEqual(['server', 'server']);
    expect([100, 600].map(statusClass)).toEqual(['other', 'other']);
  });
});

describe('warningMessages', () => {
  it('extracts the text of each Warning header value', () => {
    const header =
      '299 Elasticsearch-8.15.0-abc "this is deprecated" "Tue, 01 Jan 2026 00:00:00 GMT"\n299 Elasticsearch-8.15.0-abc "second \\"quoted\\" one"';
    expect(warningMessages(header)).toEqual(['this is deprecated', 'second "quoted" one']);
    expect(warningMessages(undefined)).toEqual([]);
    expect(warningMessages('')).toEqual([]);
    expect(warningMessages('not a warning')).toEqual(['not a warning']);
  });
});

describe('buildCurl', () => {
  it('quotes for a shell', () => {
    expect(shellQuote("it's")).toBe(`'it'\\''s'`);
    expect(shellQuote('a b')).toBe("'a b'");
  });
  it('builds a read with a placeholder user and no secret', () => {
    expect(buildCurl({ method: 'GET', path: '/_cat/indices?v', body: '' })).toBe(
      "curl -u USER: -X GET 'https://ES_HOST:9200/_cat/indices?v'",
    );
  });
  it('adds -k for a cluster without certificate verification', () => {
    expect(buildCurl({ method: 'GET', path: '/', body: '', insecure: true })).toBe("curl -k -u USER: -X GET 'https://ES_HOST:9200/'");
  });
  it('sends a JSON body with its media type and escapes single quotes', () => {
    const cmd = buildCurl({ method: 'POST', path: '/idx/_search', body: '{"q":"it\'s"}' });
    expect(cmd).toBe(
      `curl -u USER: -X POST 'https://ES_HOST:9200/idx/_search' -H 'Content-Type: application/json' -d '{"q":"it'\\''s"}'`,
    );
  });
  it('keeps NDJSON as it is, ends it with a newline, and uses --data-binary', () => {
    const cmd = buildCurl({ method: 'POST', path: '/idx/_bulk', body: '{"index":{}}\n{"a":1}' });
    expect(cmd).toContain("-H 'Content-Type: application/x-ndjson'");
    expect(cmd).toContain("--data-binary '{\"index\":{}}\n{\"a\":1}\n'");
  });
  it('uses -I for HEAD and ignores a body there', () => {
    expect(buildCurl({ method: 'HEAD', path: '/idx', body: '{}' })).toBe("curl -u USER: -I 'https://ES_HOST:9200/idx'");
  });
  it('leaves out the body when it is blank', () => {
    expect(buildCurl({ method: 'DELETE', path: '/idx', body: '  \n' })).toBe("curl -u USER: -X DELETE 'https://ES_HOST:9200/idx'");
  });
  it('never contains a password-looking part', () => {
    const cmd = buildCurl({ method: 'GET', path: '/x', body: '' });
    expect(cmd).not.toMatch(/-u [^ ]+:[^ ]/);
    expect(cmd).not.toMatch(/Authorization/i);
  });
  it('takes another base URL without doubling the slash', () => {
    expect(buildCurl({ method: 'GET', path: '/x', body: '', baseUrl: 'https://h:9200/' })).toBe("curl -u USER: -X GET 'https://h:9200/x'");
  });
});

describe('examples', () => {
  it('are valid requests the server accepts', () => {
    for (const e of EXAMPLES) {
      expect(normalizeMethod(e.method)).toBe(e.method);
      expect(e.path.startsWith('/') && !e.path.startsWith('//')).toBe(true);
      expect(needsConfirmation(e.method, e.path)).toBe(false);
      expect(e.label.startsWith(e.method)).toBe(true);
    }
  });

  it('have unique labels and bodies the console parser accepts', () => {
    expect(new Set(EXAMPLES.map((e) => e.label)).size).toBe(EXAMPLES.length);
    for (const e of EXAMPLES) {
      if (e.body === '') continue;
      expect(allowsBody(e.method), e.label).toBe(true);
      const r = lintText(e.body, bodyMode(e.path));
      expect(r.ok, `${e.label}: ${JSON.stringify(r)}`).toBe(true);
    }
  });

  it('cover the PUT and POST requests of the common tasks', () => {
    const has = (method: string, path: string) =>
      EXAMPLES.some((e) => e.method === method && pathPart(e.path) === path);
    for (const [m, p] of [
      ['PUT', '/my-index'],
      ['PUT', '/my-index/_settings'],
      ['PUT', '/_index_template/my-template'],
      ['PUT', '/_cluster/settings'],
      ['POST', '/_aliases'],
      ['POST', '/_reindex'],
      ['POST', '/my-index/_doc'],
      ['POST', '/_data_stream/_modify'],
      ['POST', '/my-index/_forcemerge'],
      ['POST', '/my-index/_search'],
    ] as const) {
      expect(has(m, p), `${m} ${p}`).toBe(true);
    }
    const settings = EXAMPLES.filter((e) => e.path === '/my-index/_settings').map((e) => e.body);
    for (const key of ['number_of_replicas', 'refresh_interval', 'lifecycle']) {
      expect(settings.some((b) => b.includes(key)), key).toBe(true);
    }
  });

  it('never use DELETE or a delete-by-query path', () => {
    for (const e of EXAMPLES) {
      expect(e.method).not.toBe('DELETE');
      expect(segmentsOf(e.path)).not.toContain('_delete_by_query');
    }
  });
});
