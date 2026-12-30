import { describe, expect, it } from 'vitest';
import { OIDC_ERRORS, oidcErrorText, parseOidcErrorCode } from './oidcErrors';

const docs = import.meta.glob('../../../docs/CONFIGURATION.md', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

/** The codes of the table "Single sign-on error codes" in docs/CONFIGURATION.md. */
function documentedCodes(): string[] {
  const doc = Object.values(docs)[0] ?? '';
  const start = doc.indexOf('Single sign-on error codes');
  expect(start).toBeGreaterThan(0);
  const rest = doc.slice(start);
  const end = rest.indexOf('\n## ');
  const section = end < 0 ? rest : rest.slice(0, end);
  return [...section.matchAll(/^\| `([a-z_]+)` \|/gm)].map((m) => m[1] as string);
}

describe('single sign-on error messages', () => {
  it('has a message for every documented code, and documents every code it has', () => {
    const documented = documentedCodes();
    expect(documented.length).toBeGreaterThanOrEqual(19);
    expect([...documented].sort()).toEqual(Object.keys(OIDC_ERRORS).sort());
  });

  it('every message is a sentence and a hint', () => {
    for (const [code, text] of Object.entries(OIDC_ERRORS)) {
      expect(text.title.endsWith('.'), code).toBe(true);
      expect(text.hint.length, code).toBeGreaterThan(10);
    }
  });

  it('an unknown code gets the generic message and keeps its code', () => {
    const text = oidcErrorText('something_new');
    expect(text.code).toBe('something_new');
    expect(text.title).toBe('The sign-in did not work.');
  });

  it('only a code-shaped text is accepted from the address', () => {
    expect(parseOidcErrorCode('state_mismatch')).toBe('state_mismatch');
    expect(parseOidcErrorCode('<b>')).toBeUndefined();
    expect(parseOidcErrorCode(null)).toBeUndefined();
    expect(parseOidcErrorCode('')).toBeUndefined();
  });
});
