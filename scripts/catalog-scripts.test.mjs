// Unit tests of the pure parts of the catalog generator and verifier: `node --test scripts/`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { alts, bodyFor, concrete, knownCrash, probeValue, splitTop, unknownKey } from './catalog-probe-lib.mjs';
import { fixMask, inStack, startsAfter, urlComplete } from './gen-console-catalog.mjs';

test('probeValue follows the declared type', () => {
  assert.equal(probeValue('str'), 'probe');
  assert.equal(probeValue('field'), 'probe');
  assert.equal(probeValue('num'), 0);
  assert.equal(probeValue('bool'), true);
  assert.equal(probeValue('enum:and|or'), 'and');
  assert.deepEqual(probeValue('arr:str'), []);
  assert.deepEqual(probeValue('obj:Foo'), {});
  assert.deepEqual(probeValue('map:name:str'), {});
  assert.equal(probeValue('num~str'), 0);
  assert.deepEqual(probeValue('(arr:str)~str'), []);
  assert.equal(probeValue(''), 'probe');
});

test('alts sees through arrays and unions', () => {
  assert.deepEqual(alts('arr:obj:A~str'), [{ k: 'obj', id: 'A' }, { k: 'leaf' }]);
  assert.deepEqual(splitTop('a~(b~c)~d', '~'), ['a', '(b~c)', 'd']);
});

test('bodyFor nests the key under its chain', () => {
  assert.deepEqual(bodyFor({ chain: ['query', 'match'], key: 'x', leaf: 1 }), { query: { match: { x: 1 } } });
});

test('unknownKey: a key the parser dispatched to is known whatever nested message follows', () => {
  const nested = '[1:33] [knn] failed to parse field [query_vector_builder] | [1:33] unknown field [query_vector_builder]';
  assert.equal(unknownKey(nested, 'query_vector_builder'), false);
  assert.ok(unknownKey('[1:36] [collapse] failed to parse field [inner_hits] | [1:28] unknown field [field]', 'field'));
});

test('unknownKey and concrete and knownCrash', () => {
  assert.ok(unknownKey('x [1:2] unknown field [slop] here', 'slop'));
  assert.ok(!unknownKey('unknown field [other]', 'slop'));
  assert.equal(concrete('/{index}/_doc/{id}', 'p'), '/p/_doc/p');
  assert.ok(knownCrash({ chain: ['query', 'script'], key: 'boost' }));
  assert.ok(!knownCrash({ chain: ['query', 'match'], key: 'boost' }));
});

test('inStack hides private, feature flag, serverless-only, and later releases', () => {
  assert.ok(inStack({ stack: { since: '8.0.0' } }, 8));
  assert.ok(!inStack({ stack: { visibility: 'private' } }, 9));
  assert.ok(!inStack({ stack: { visibility: 'feature_flag', since: '9.1.0' } }, 9));
  assert.ok(!inStack({ serverless: { stability: 'stable' } }, 9));
  assert.ok(!inStack({ stack: { since: '9.0.0' } }, 8));
  assert.ok(!inStack({ stack: { since: '8.20.0' } }, 8));
  assert.ok(inStack({ stack: { since: '8.19.0' } }, 8));
  assert.ok(startsAfter('9.5.0', 9));
  assert.ok(!startsAfter(undefined, 8));
});

test('urlComplete drops a url without a required path parameter', () => {
  const req = { path: [{ name: 'id', required: true }, { name: 'index', required: false }] };
  assert.ok(urlComplete({ path: '/_x/{id}' }, req));
  assert.ok(!urlComplete({ path: '/_x' }, req));
  assert.ok(urlComplete({ path: '/_x' }, { path: [{ name: 'id', required: false }] }));
});

test('fixMask: backported items and live overrides', () => {
  assert.equal(fixMask(2, [8, 18], 'Nope.x'), 3);
  assert.equal(fixMask(2, [9, 1], 'Nope.x'), 2);
  assert.equal(fixMask(2, null, 'Nope.x'), 2);
  assert.equal(fixMask(1, [8, 0], 'Nope.x'), 1);
  assert.equal(fixMask(2, null, 'QueryContainer.kql'), 3);
});
