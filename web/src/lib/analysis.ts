/**
 * Pure logic of the Analysis screen (ARCHITECTURE 5.19): the form model, the request it builds,
 * the static lists of built-in components, the ready examples, the highlighting of token spans in
 * the source text, and the comparison of two stages of an explain answer. No Svelte in here.
 */
import type { AnalysisToken } from '../api-types/AnalysisToken';
import type { AnalyzeRequest } from '../api-types/AnalyzeRequest';

export type AnalysisMode = 'analyzer' | 'field' | 'custom';

export interface AnalysisForm {
  mode: AnalysisMode;
  /** A concrete index name, or empty for the built-in components only. */
  index: string;
  analyzer: string;
  /** Set instead of `analyzer` when a normalizer of the index is chosen. */
  normalizer: string;
  field: string;
  tokenizer: string;
  filters: string[];
  charFilters: string[];
  text: string;
  explain: boolean;
}

export function defaultAnalysisForm(): AnalysisForm {
  return {
    mode: 'analyzer',
    index: '',
    analyzer: 'standard',
    normalizer: '',
    field: '',
    tokenizer: 'standard',
    filters: [],
    charFilters: [],
    text: '',
    explain: false,
  };
}

/** What the server enforces (`ap_es::analysis`), repeated here to warn before sending. */
export const MAX_TEXT_BYTES = 64 * 1024;

export const BUILTIN_ANALYZERS = [
  'standard',
  'simple',
  'whitespace',
  'stop',
  'keyword',
  'pattern',
  'fingerprint',
  'english',
  'french',
  'german',
  'spanish',
  'italian',
  'portuguese',
  'dutch',
  'russian',
  'czech',
  'cjk',
] as const;

export const BUILTIN_TOKENIZERS = [
  'standard',
  'whitespace',
  'letter',
  'lowercase',
  'keyword',
  'classic',
  'uax_url_email',
  'pattern',
  'simple_pattern',
  'char_group',
  'path_hierarchy',
  'ngram',
  'edge_ngram',
  'thai',
] as const;

export const BUILTIN_TOKEN_FILTERS = [
  'lowercase',
  'uppercase',
  'asciifolding',
  'stop',
  'trim',
  'reverse',
  'unique',
  'length',
  'porter_stem',
  'snowball',
  'stemmer',
  'kstem',
  'classic',
  'apostrophe',
  'elision',
  'word_delimiter',
  'word_delimiter_graph',
  'shingle',
  'ngram',
  'edge_ngram',
  'decimal_digit',
  'cjk_width',
  'cjk_bigram',
  'truncate',
  'remove_duplicates',
] as const;

export const BUILTIN_CHAR_FILTERS = ['html_strip', 'mapping', 'pattern_replace'] as const;

export interface AnalysisExample {
  id: string;
  label: string;
  text: string;
  form: Partial<AnalysisForm>;
}

/** The ready examples: each fills the form (and the text) without sending anything. */
export const EXAMPLES: readonly AnalysisExample[] = [
  {
    id: 'standard',
    label: 'Standard analyzer',
    text: "The 2 QUICK Brown-Foxes jumped over the lazy dog's bone.",
    form: { mode: 'analyzer', analyzer: 'standard', normalizer: '', explain: false },
  },
  {
    id: 'whitespace',
    label: 'Whitespace analyzer',
    text: 'Keep Case-and punctuation, split only on spaces!',
    form: { mode: 'analyzer', analyzer: 'whitespace', normalizer: '', explain: false },
  },
  {
    id: 'keyword',
    label: 'Keyword analyzer',
    text: 'Exactly One Token, Whatever It Contains',
    form: { mode: 'analyzer', analyzer: 'keyword', normalizer: '', explain: false },
  },
  {
    id: 'custom',
    label: 'Custom: lowercase + asciifolding',
    text: '<p>Crème Brûlée à la Maison</p>',
    form: {
      mode: 'custom',
      tokenizer: 'standard',
      charFilters: ['html_strip'],
      filters: ['lowercase', 'asciifolding'],
      explain: true,
    },
  },
];

/** The form after loading an example (the index stays as it is only when the example needs none). */
export function applyExample(form: AnalysisForm, example: AnalysisExample): AnalysisForm {
  return {
    ...defaultAnalysisForm(),
    ...example.form,
    index: '',
    text: example.text,
    filters: [...(example.form.filters ?? [])],
    charFilters: [...(example.form.charFilters ?? [])],
    // Keep nothing from the old form except what the example does not set.
    explain: example.form.explain ?? form.explain,
  };
}

/** Why a form cannot be sent yet (a key for the view's texts), or null when it can. */
export type FormProblem = 'text' | 'textTooLarge' | 'index' | 'field' | 'analyzer';

export function formProblem(form: AnalysisForm): FormProblem | null {
  if (form.text.trim() === '') return 'text';
  if (new TextEncoder().encode(form.text).length > MAX_TEXT_BYTES) return 'textTooLarge';
  if (form.mode === 'field') {
    if (form.index.trim() === '') return 'index';
    if (form.field === '') return 'field';
  }
  if (form.mode === 'analyzer' && form.analyzer === '' && form.normalizer === '') return 'analyzer';
  return null;
}

/** The request body for a form; names that are not used in the mode are left out. */
export function buildRequest(form: AnalysisForm): AnalyzeRequest {
  const request: AnalyzeRequest = { text: form.text };
  const index = form.index.trim();
  if (index !== '') request.index = index;
  if (form.mode === 'analyzer') {
    if (form.normalizer !== '') request.normalizer = form.normalizer;
    else if (form.analyzer !== '') request.analyzer = form.analyzer;
  } else if (form.mode === 'field') {
    request.field = form.field;
  } else {
    if (form.tokenizer !== '') request.tokenizer = form.tokenizer;
    if (form.filters.length > 0) request.filter = [...form.filters];
    if (form.charFilters.length > 0) request.char_filter = [...form.charFilters];
  }
  if (form.explain) request.explain = true;
  return request;
}

/** The value of the analyzer select: `a:<name>` or `n:<name>` (a normalizer). */
export function analyzerChoice(form: Pick<AnalysisForm, 'analyzer' | 'normalizer'>): string {
  if (form.normalizer !== '') return `n:${form.normalizer}`;
  return form.analyzer === '' ? '' : `a:${form.analyzer}`;
}

export function setAnalyzerChoice(form: Pick<AnalysisForm, 'analyzer' | 'normalizer'>, choice: string): void {
  form.analyzer = choice.startsWith('a:') ? choice.slice(2) : '';
  form.normalizer = choice.startsWith('n:') ? choice.slice(2) : '';
}

/** Adds a free-text entry to a list unless it is empty or already there. */
export function addTag(list: readonly string[], raw: string): string[] {
  const name = raw.trim();
  if (name === '' || list.includes(name)) return [...list];
  return [...list, name];
}

// ---- spans in the source text ----

/** A run of the source text with the same highlighting. */
export interface Segment {
  text: string;
  /** Some token covers this run. */
  covered: boolean;
  /** The active span covers this run. */
  active: boolean;
}

/**
 * Splits `text` for display: the runs covered by any token (offsets are UTF-16 code units, which
 * is what JavaScript string indices are) and the run covered by the `active` span. Offsets outside
 * the text are clamped; empty spans cover nothing. Linear in the text and token counts.
 */
export function sourceSegments(
  text: string,
  tokens: readonly Pick<AnalysisToken, 'start_offset' | 'end_offset'>[],
  active: Pick<AnalysisToken, 'start_offset' | 'end_offset'> | null,
): Segment[] {
  const n = text.length;
  const clamp = (v: number) => Math.max(0, Math.min(n, v));
  const depth = new Int32Array(n + 1);
  const cuts = new Set<number>([0, n]);
  for (const t of tokens) {
    const s = clamp(t.start_offset);
    const e = clamp(t.end_offset);
    if (e <= s) continue;
    depth[s]! += 1;
    depth[e]! -= 1;
    cuts.add(s);
    cuts.add(e);
  }
  const act = active ? ([clamp(active.start_offset), clamp(active.end_offset)] as const) : null;
  if (act && act[1] > act[0]) {
    cuts.add(act[0]);
    cuts.add(act[1]);
  }
  const points = [...cuts].sort((a, b) => a - b);
  const out: Segment[] = [];
  let running = 0;
  let at = 0;
  for (let i = 0; i + 1 < points.length; i++) {
    const s = points[i]!;
    const e = points[i + 1]!;
    for (; at <= s; at++) running += depth[at]!;
    out.push({
      text: text.slice(s, e),
      covered: running > 0,
      active: act !== null && act[0] <= s && e <= act[1] && act[1] > act[0],
    });
  }
  return out;
}

// ---- stages ----

export type TokenStatus = 'same' | 'changed' | 'added';

export interface StageToken {
  token: AnalysisToken;
  status: TokenStatus;
  /** The text this token had in the previous stage, for `changed`. */
  from?: string;
}

export interface StageDiff {
  tokens: StageToken[];
  /** Tokens of the previous stage that this stage dropped. */
  removed: AnalysisToken[];
}

const spanKey = (t: AnalysisToken) => `${t.position}:${t.start_offset}:${t.end_offset}`;

/**
 * Compares a stage with the one before it. A token is matched by position and offsets (filters keep
 * both): the same text is `same`, another text `changed`; a token nobody matches is `added`
 * (synonyms, n-grams), and an unmatched token of the previous stage is `removed` (stop words).
 */
export function stageDiff(previous: readonly AnalysisToken[], next: readonly AnalysisToken[]): StageDiff {
  const pool = new Map<string, AnalysisToken[]>();
  for (const t of previous) {
    const key = spanKey(t);
    const list = pool.get(key);
    if (list) list.push(t);
    else pool.set(key, [t]);
  }
  const used = new Set<AnalysisToken>();
  const tokens: StageToken[] = next.map((token) => {
    const candidates = pool.get(spanKey(token)) ?? [];
    const exact = candidates.find((c) => !used.has(c) && c.token === token.token);
    if (exact) {
      used.add(exact);
      return { token, status: 'same' };
    }
    const other = candidates.find((c) => !used.has(c));
    if (other) {
      used.add(other);
      return { token, status: 'changed', from: other.token };
    }
    return { token, status: 'added' };
  });
  return { tokens, removed: previous.filter((t) => !used.has(t)) };
}

/** The tokens of the last stage of an explain answer (what the analyzer finally produces). */
export function finalTokens(detail: {
  tokenizer?: { tokens: AnalysisToken[] } | undefined;
  token_filters: { tokens: AnalysisToken[] }[];
  analyzer?: { tokens: AnalysisToken[] } | undefined;
}): AnalysisToken[] {
  const lastFilter = detail.token_filters[detail.token_filters.length - 1];
  return lastFilter?.tokens ?? detail.analyzer?.tokens ?? detail.tokenizer?.tokens ?? [];
}
