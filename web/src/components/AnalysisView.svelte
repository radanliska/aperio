<script lang="ts">
  import Loading from './Loading.svelte';
  import { onDestroy } from 'svelte';
  import type { AnalyzeResponse } from '../api-types/AnalyzeResponse';
  import type { IndexAnalysis } from '../api-types/IndexAnalysis';
  import { api } from '../lib/api';
  import {
    analyzerChoice,
    applyExample,
    BUILTIN_ANALYZERS,
    BUILTIN_CHAR_FILTERS,
    BUILTIN_TOKEN_FILTERS,
    BUILTIN_TOKENIZERS,
    buildRequest,
    EXAMPLES,
    formProblem,
    setAnalyzerChoice,
    type AnalysisMode,
    type FormProblem,
  } from '../lib/analysis';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import AnalysisResult from './AnalysisResult.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import IndexCombo from './IndexCombo.svelte';
  import TagInput from './TagInput.svelte';

  const TEXT = {
    intro:
      'Test how Elasticsearch turns text into tokens: with a built-in or index analyzer, with the analyzer of a field, or with a tokenizer and filters you pick. Nothing is stored; the text is only sent to the cluster you are viewing.',
    formRegion: 'Analysis settings',
    mode: 'Mode',
    modeHint:
      'Analyzer: a named analyzer, built in or defined in an index. Field of an index: the analyzer that index applies to a field. Custom: a tokenizer with token filters and character filters you choose.',
    modes: { analyzer: 'Analyzer', field: 'Field of an index', custom: 'Custom' } as Record<AnalysisMode, string>,
    index: 'Index',
    indexNone: 'none: built-in components only',
    indexPlaceholder: 'Index name (optional)',
    indexHint:
      'Leave empty to use built-in components only. Choose an index to use the analyzers, filters and fields it defines. Type to search the indices of the cluster.',
    infoLoading: 'Reading the analysis settings of the index…',
    infoFailed: 'The analysis settings of this index could not be read:',
    infoSummary: (p: { analyzers: number; fields: number }) =>
      `${p.analyzers} analyzers and ${p.fields} text fields defined in this index.`,
    fieldsCut: 'The field list was cut at 5,000 fields; type the field name in a request through the REST console for others.',
    analyzer: 'Analyzer',
    analyzerNone: 'Choose an analyzer',
    groupBuiltin: 'Built-in analyzers',
    groupIndex: 'Defined in the index',
    groupNormalizers: 'Normalizers of the index',
    field: 'Field',
    fieldNone: 'Choose a field',
    fieldNeedsIndex: 'Choose an index first.',
    fieldAnalyzer: (p: { analyzer: string; search: string }) =>
      p.search ? `Analyzer: ${p.analyzer}. Search analyzer: ${p.search}.` : `Analyzer: ${p.analyzer}.`,
    fieldKeyword: 'This field has no analyzer of its own (keyword rules apply).',
    fieldDefault: 'Analyzer: the index default (standard).',
    tokenizer: 'Tokenizer',
    tokenizerBuiltin: 'Built-in tokenizers',
    tokenizerIndex: 'Defined in the index',
    filters: 'Token filters',
    filtersHint:
      'Applied in the order listed. Pick from the suggestions or type any name, including filters defined in the chosen index.',
    charFilters: 'Character filters',
    charFiltersHint:
      'Change the text before it is cut into tokens. Applied in the order listed. Type any name, including character filters defined in the chosen index.',
    text: 'Text to analyze',
    textPlaceholder: 'Type or paste the text',
    textHint: 'Ctrl+Enter (Cmd+Enter on a Mac) analyzes from anywhere in this form. Up to 64 KiB.',
    explain: 'Explain',
    explainHint:
      'Also report the output of every stage: character filters, the tokenizer, and each token filter. Shown in the Stages view. A built-in analyzer reports only its final tokens.',
    examples: 'Examples',
    examplesHint: 'Each example fills the form and the text. Nothing is sent until you press Analyze.',
    analyze: 'Analyze',
    analyzing: 'Analyzing…',
    problems: {
      text: 'Type some text to analyze.',
      textTooLarge: 'The text is larger than 64 KiB.',
      index: 'Choose an index for the field mode.',
      field: 'Choose a field.',
      analyzer: 'Choose an analyzer.',
    } as Record<FormProblem, string>,
    waiting: 'Waiting for Elasticsearch…',
    errorLabel: 'The analysis failed',
  };

  let { ctx }: { ctx: ClusterContext } = $props();

  // The form and the last result live in the ClusterContext: they survive switching tabs.
  const form = $derived(ctx.analysisForm);
  const result = $derived(ctx.analysisResult);

  let running = $state(false);
  let error = $state<unknown>(null);
  let showProblem = $state(false);
  let controller: AbortController | undefined;

  const problem = $derived(formProblem(form));

  // ---- what the chosen index defines ----
  let info = $state.raw<IndexAnalysis | null>(null);
  let infoError = $state<string | null>(null);
  let infoLoading = $state(false);
  let infoTimer: ReturnType<typeof setTimeout> | undefined;
  let infoController: AbortController | undefined;

  $effect(() => {
    const index = form.index.trim();
    clearTimeout(infoTimer);
    infoController?.abort();
    info = null;
    infoError = null;
    if (index === '') {
      infoLoading = false;
      return;
    }
    infoLoading = true;
    infoTimer = setTimeout(async () => {
      const mine = (infoController = new AbortController());
      try {
        const res = await api.get<IndexAnalysis>(`${ctx.apiBase}/analysis/${encodeURIComponent(index)}`, undefined, mine.signal);
        if (!mine.signal.aborted) info = res;
      } catch (e) {
        if (!mine.signal.aborted) infoError = e instanceof Error ? e.message : String(e);
      } finally {
        if (!mine.signal.aborted) infoLoading = false;
      }
    }, 350);
  });

  onDestroy(() => {
    clearTimeout(infoTimer);
    infoController?.abort();
    controller?.abort();
  });

  const field = $derived(info?.fields.find((f) => f.path === form.field) ?? null);

  async function analyze() {
    if (problem) {
      showProblem = true;
      return;
    }
    showProblem = false;
    controller?.abort();
    const mine = (controller = new AbortController());
    running = true;
    error = null;
    const source = form.text;
    try {
      const response = await api.post<AnalyzeResponse>(`${ctx.apiBase}/analyze`, buildRequest(form), mine.signal);
      if (mine.signal.aborted) return;
      ctx.analysisResult = { response, source };
    } catch (e) {
      if (mine.signal.aborted) return;
      ctx.analysisResult = null;
      error = e;
    } finally {
      if (!mine.signal.aborted) running = false;
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void analyze();
    }
  }
</script>

<div class="analysis" onkeydown={onKeydown} role="presentation" data-testid="analysis">
  <p class="intro">{TEXT.intro}</p>
  <div class="layout">
    <form class="form" aria-label={TEXT.formRegion} onsubmit={(e) => { e.preventDefault(); void analyze(); }}>
      <fieldset class="modes" data-testid="analysis-mode">
        <legend>{TEXT.mode}<Hint text={TEXT.modeHint} label="About the modes" /></legend>
        {#each ['analyzer', 'field', 'custom'] as const as m (m)}
          <label class="radio">
            <input type="radio" name="analysis-mode" value={m} bind:group={form.mode} data-testid={`analysis-mode-${m}`} />
            <span>{TEXT.modes[m]}</span>
          </label>
        {/each}
      </fieldset>

      <div class="row">
        <span class="label">{TEXT.index}<Hint text={TEXT.indexHint} label="About the index" /></span>
        <IndexCombo bind:value={form.index} apiBase={ctx.apiBase} label={TEXT.index} placeholder={TEXT.indexPlaceholder} testid="analysis-index" />
        {#if infoLoading}
          <span class="muted small"><Loading text={TEXT.infoLoading} /></span>
        {:else if infoError}
          <span class="problem small" data-testid="analysis-info-error">{TEXT.infoFailed} {infoError}</span>
        {:else if info}
          <span class="muted small" data-testid="analysis-info">{TEXT.infoSummary({ analyzers: info.analyzers.length, fields: info.fields.length })}</span>
          {#if info.fields_truncated}<span class="muted small">{TEXT.fieldsCut}</span>{/if}
        {/if}
      </div>

      {#if form.mode === 'analyzer'}
        <label class="row">
          <span class="label">{TEXT.analyzer}</span>
          <select
            data-testid="analysis-analyzer"
            value={analyzerChoice(form)}
            onchange={(e) => setAnalyzerChoice(form, e.currentTarget.value)}
          >
            <option value="">{TEXT.analyzerNone}</option>
            <optgroup label={TEXT.groupBuiltin}>
              {#each BUILTIN_ANALYZERS as a (a)}<option value={`a:${a}`}>{a}</option>{/each}
            </optgroup>
            {#if info && info.analyzers.length > 0}
              <optgroup label={TEXT.groupIndex}>
                {#each info.analyzers as a (a)}<option value={`a:${a}`}>{a}</option>{/each}
              </optgroup>
            {/if}
            {#if info && info.normalizers.length > 0}
              <optgroup label={TEXT.groupNormalizers}>
                {#each info.normalizers as n (n)}<option value={`n:${n}`}>{n}</option>{/each}
              </optgroup>
            {/if}
            {#if form.analyzer !== '' && !(BUILTIN_ANALYZERS as readonly string[]).includes(form.analyzer) && !info?.analyzers.includes(form.analyzer)}
              <option value={`a:${form.analyzer}`}>{form.analyzer}</option>
            {/if}
            {#if form.normalizer !== '' && !info?.normalizers.includes(form.normalizer)}
              <option value={`n:${form.normalizer}`}>{form.normalizer}</option>
            {/if}
          </select>
        </label>
      {:else if form.mode === 'field'}
        <label class="row">
          <span class="label">{TEXT.field}</span>
          <select data-testid="analysis-field" bind:value={form.field} disabled={!info}>
            <option value="">{info ? TEXT.fieldNone : TEXT.fieldNeedsIndex}</option>
            {#if info}
              {#each info.fields as f (f.path)}<option value={f.path}>{f.path} ({f.type})</option>{/each}
            {/if}
            {#if form.field !== '' && info && !field}<option value={form.field}>{form.field}</option>{/if}
          </select>
          {#if field}
            <span class="muted small" data-testid="analysis-field-analyzer">
              {#if field.analyzer}
                {TEXT.fieldAnalyzer({ analyzer: field.analyzer, search: field.search_analyzer ?? '' })}
              {:else if field.type === 'keyword' || field.type === 'constant_keyword' || field.type === 'wildcard'}
                {field.normalizer ? `Normalizer: ${field.normalizer}.` : TEXT.fieldKeyword}
              {:else}
                {TEXT.fieldDefault}
              {/if}
            </span>
          {/if}
        </label>
      {:else}
        <label class="row">
          <span class="label">{TEXT.tokenizer}</span>
          <select data-testid="analysis-tokenizer" bind:value={form.tokenizer}>
            <optgroup label={TEXT.tokenizerBuiltin}>
              {#each BUILTIN_TOKENIZERS as t (t)}<option value={t}>{t}</option>{/each}
            </optgroup>
            {#if info && info.tokenizers.length > 0}
              <optgroup label={TEXT.tokenizerIndex}>
                {#each info.tokenizers as t (t)}<option value={t}>{t}</option>{/each}
              </optgroup>
            {/if}
            {#if form.tokenizer !== '' && !(BUILTIN_TOKENIZERS as readonly string[]).includes(form.tokenizer) && !info?.tokenizers.includes(form.tokenizer)}
              <option value={form.tokenizer}>{form.tokenizer}</option>
            {/if}
          </select>
        </label>
        <div class="row">
          <span class="label">{TEXT.filters}<Hint text={TEXT.filtersHint} label="About the token filters" /></span>
          <TagInput bind:values={form.filters} label={TEXT.filters} suggestions={[...BUILTIN_TOKEN_FILTERS, ...(info?.filters ?? [])]} testid="analysis-filters" />
        </div>
        <div class="row">
          <span class="label">{TEXT.charFilters}<Hint text={TEXT.charFiltersHint} label="About the character filters" /></span>
          <TagInput bind:values={form.charFilters} label={TEXT.charFilters} suggestions={[...BUILTIN_CHAR_FILTERS, ...(info?.char_filters ?? [])]} testid="analysis-char-filters" />
        </div>
      {/if}

      <label class="row">
        <span class="label">{TEXT.text}<Hint text={TEXT.textHint} label="About the text" /></span>
        <textarea
          rows="6"
          spellcheck="false"
          placeholder={TEXT.textPlaceholder}
          bind:value={form.text}
          data-testid="analysis-text"
        ></textarea>
      </label>

      <div class="actions">
        <label class="check">
          <input type="checkbox" bind:checked={form.explain} data-testid="analysis-explain" />
          <span>{TEXT.explain}</span>
        </label>
        <Hint text={TEXT.explainHint} label="About explain" />
        <button type="submit" class="primary" disabled={running} data-testid="analysis-run">{running ? TEXT.analyzing : TEXT.analyze}</button>
      </div>
      {#if showProblem && problem}
        <p class="problem" role="alert" data-testid="analysis-problem">{TEXT.problems[problem]}</p>
      {/if}

      <div class="examples" role="group" aria-label={TEXT.examples}>
        <span class="label">{TEXT.examples}<Hint text={TEXT.examplesHint} label="About the examples" /></span>
        <div class="buttons">
          {#each EXAMPLES as ex (ex.id)}
            <button
              type="button"
              data-testid={`analysis-example-${ex.id}`}
              onclick={() => {
                ctx.analysisForm = applyExample(form, ex);
                showProblem = false;
              }}>{ex.label}</button
            >
          {/each}
        </div>
      </div>
    </form>

    <div class="out" aria-live="polite">
      {#if running}
        <p class="muted" role="status">{TEXT.waiting}</p>
      {:else if error}
        <div data-testid="analysis-error"><ErrorView {error} onretry={() => void analyze()} /></div>
      {:else if result}
        <AnalysisResult response={result.response} source={result.source} />
      {/if}
    </div>
  </div>
</div>

<style>
  .analysis {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 12px 16px 24px;
  }
  .intro {
    margin: 0 0 12px;
    color: var(--text-muted);
  }
  .layout {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 16px;
    align-items: start;
  }
  @media (min-width: 1000px) {
    .layout {
      grid-template-columns: minmax(300px, 400px) minmax(0, 1fr);
    }
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
  }
  .row {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .label,
  legend {
    font-weight: 600;
  }
  fieldset {
    margin: 0;
    padding: 0;
    border: 0;
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
  }
  legend {
    padding: 0;
    margin-bottom: 4px;
    width: 100%;
  }
  .radio,
  .check {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  select,
  textarea {
    width: 100%;
    padding: 5px 8px;
    font: inherit;
  }
  textarea {
    font-family: var(--mono);
    resize: vertical;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .primary {
    margin-left: auto;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 4px;
  }
  .small {
    font-size: 12.5px;
  }
  .muted {
    color: var(--text-muted);
  }
  .problem {
    margin: 0;
    color: var(--error);
  }
  .out {
    min-width: 0;
  }
</style>
