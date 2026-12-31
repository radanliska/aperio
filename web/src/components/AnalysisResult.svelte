<script lang="ts">
  import type { AnalysisToken } from '../api-types/AnalysisToken';
  import type { AnalyzeResponse } from '../api-types/AnalyzeResponse';
  import { finalTokens, sourceSegments, stageDiff } from '../lib/analysis';
  import { TableSort } from '../lib/tablesort.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    count: (p: { count: number; one: boolean }) => (p.one ? '1 token' : `${p.count.toLocaleString('en-US')} tokens`),
    took: (p: { ms: number }) => `${p.ms} ms`,
    truncated: (p: { max: string }) =>
      `The answer was cut: only the first ${p.max} tokens of a list are shown. Analyze a shorter text to see the rest.`,
    noTokens: 'The analysis produced no tokens.',
    views: 'Result view',
    viewTable: 'Table',
    viewStrip: 'Token strip',
    viewStages: 'Stages',
    token: 'Token',
    type: 'Type',
    position: 'Position',
    offsets: 'Offsets',
    length: 'Length',
    source: 'Source text',
    sourceHint:
      'The input text. Every part that became a token is underlined; hover or focus a token to see where it came from. With a character filter such as html_strip the offsets still point into this original text.',
    showMore: (p: { count: number }) => `Show ${p.count} more`,
    tableShown: (p: { shown: number; total: number }) => `Showing ${p.shown} of ${p.total} tokens.`,
    positionHint:
      'Position is the order of the token in the text, starting at 0. A stop-word filter removes a token but leaves a gap, so later positions skip a number. Several tokens at one position are alternatives (synonyms).',
    offsetsHint:
      'Start and end offset: where the token was found in the original text, counted in UTF-16 code units (like JavaScript string indices). The end is exclusive.',
    typeHint:
      'The type the tokenizer gave the token, for example <ALPHANUM>, <NUM>, or word. Token filters keep it.',
    lengthHint:
      'Position length is how many positions the token spans. It is 1 for ordinary tokens and larger for multi-word synonyms; it is absent when Elasticsearch does not report it.',
    stagesHint:
      'Explain shows the output of every stage in order: character filters change the text, the tokenizer cuts it into tokens, then each token filter changes the list. Tokens that differ from the stage before are marked.',
    charFilter: (p: { name: string }) => `Character filter: ${p.name}`,
    tokenizer: (p: { name: string }) => `Tokenizer: ${p.name}`,
    tokenFilter: (p: { name: string }) => `Token filter: ${p.name}`,
    analyzerStage: (p: { name: string }) => `Analyzer: ${p.name}`,
    builtinNote:
      'This analyzer is built in: Elasticsearch reports only its final tokens, not each stage. Use the Custom mode to see every stage.',
    textChanged: 'changed',
    textSame: 'unchanged',
    was: (p: { from: string }) => `was ${p.from}`,
    added: 'new',
    removed: 'Removed',
    nothingRemoved: 'No token removed',
    stageEmpty: 'no tokens',
    textShort: (p: { index: number }) => `Text ${p.index}`,
  };

  let { response, source }: { response: AnalyzeResponse; source: string } = $props();

  const PAGE = 500;
  const TOKEN_MAX = '10,000';
  type View = 'table' | 'strip' | 'stages';
  let view = $state<View>('table');
  let shown = $state(PAGE);
  let hover = $state<AnalysisToken | null>(null);

  const detail = $derived(response.detail ?? null);
  // The tokens come in text order; a click on a header re-sorts them (no column: the order of the text).
  const ts = new TableSort({ sort: '', dir: 'asc' });
  const tokenValue = (t: AnalysisToken, k: string): string | number | null =>
    k === 'token' ? t.token : k === 'type' ? t.type : k === 'position' ? t.position : k === 'offsets' ? t.start_offset : (t.position_length ?? null);
  const tokens = $derived<AnalysisToken[]>(response.tokens ?? (detail ? finalTokens(detail) : []));
  const current = $derived<View>(view === 'stages' && !detail ? 'table' : view);
  const segments = $derived(sourceSegments(source, tokens, hover));

  $effect(() => {
    void response;
    shown = PAGE;
    hover = null;
  });

  /** The stages of an explain answer, each compared with the one before it. */
  const stages = $derived.by(() => {
    if (!detail) return [];
    const out: {
      key: string;
      title: string;
      tokens: ReturnType<typeof stageDiff>['tokens'];
      removed: AnalysisToken[];
    }[] = [];
    let previous: AnalysisToken[] = [];
    const push = (key: string, title: string, list: AnalysisToken[], compare: boolean) => {
      const d = compare ? stageDiff(previous, list) : stageDiff(list, list);
      out.push({ key, title, tokens: d.tokens, removed: compare ? d.removed : [] });
      previous = list;
    };
    if (detail.tokenizer) push('tokenizer', TEXT.tokenizer({ name: detail.tokenizer.name }), detail.tokenizer.tokens, false);
    detail.token_filters.forEach((f, i) => push(`filter-${i}`, TEXT.tokenFilter({ name: f.name }), f.tokens, true));
    if (detail.analyzer) push('analyzer', TEXT.analyzerStage({ name: detail.analyzer.name }), detail.analyzer.tokens, false);
    return out;
  });

  const views = $derived<{ id: View; label: string }[]>([
    { id: 'table', label: TEXT.viewTable },
    { id: 'strip', label: TEXT.viewStrip },
    ...(detail ? [{ id: 'stages' as View, label: TEXT.viewStages }] : []),
  ]);

  function onTabKey(e: KeyboardEvent) {
    const ids = views.map((v) => v.id);
    const at = ids.indexOf(current);
    let next = at;
    if (e.key === 'ArrowRight') next = (at + 1) % ids.length;
    else if (e.key === 'ArrowLeft') next = (at - 1 + ids.length) % ids.length;
    else return;
    e.preventDefault();
    view = ids[next]!;
    queueMicrotask(() => document.getElementById(`analysis-tab-${view}`)?.focus());
  }
</script>

<section class="result" data-testid="analysis-result" aria-label="Analysis result">
  <div class="summary">
    <strong data-testid="analysis-count">{TEXT.count({ count: tokens.length, one: tokens.length === 1 })}</strong>
    <span class="muted" data-testid="analysis-took">{TEXT.took({ ms: response.took_ms })}</span>
    <div class="tabs" role="tablist" aria-label={TEXT.views} tabindex="-1" onkeydown={onTabKey}>
      {#each views as v (v.id)}
        <button
          type="button"
          role="tab"
          id={`analysis-tab-${v.id}`}
          aria-selected={current === v.id}
          tabindex={current === v.id ? 0 : -1}
          class:on={current === v.id}
          data-testid={`analysis-view-${v.id}`}
          onclick={() => (view = v.id)}>{v.label}</button
        >
      {/each}
    </div>
    {#if detail}<Hint text={TEXT.stagesHint} label="About the stages view" align="end" />{/if}
  </div>

  {#if response.truncated}
    <p class="notice" role="status" data-testid="analysis-truncated">{TEXT.truncated({ max: TOKEN_MAX })}</p>
  {/if}

  {#if current === 'table'}
    {#if tokens.length === 0}
      <p class="muted">{TEXT.noTokens}</p>
    {:else}
      <div class="tablewrap">
        <table data-resize-exempt="dialog, drawer, popup or nested table" data-testid="analysis-table">
          <thead>
            <tr>
              <SortTh label={TEXT.token} {...ts.col('token')} />
              <SortTh label={TEXT.type} {...ts.col('type')}><Hint text={TEXT.typeHint} label="About the token type" /></SortTh>
              <SortTh label={TEXT.position} {...ts.col('position', 'number')}><Hint text={TEXT.positionHint} label="About the position" /></SortTh>
              <SortTh label={TEXT.offsets} {...ts.col('offsets', 'number')}><Hint text={TEXT.offsetsHint} label="About the offsets" /></SortTh>
              <SortTh label={TEXT.length} {...ts.col('length', 'number')}><Hint text={TEXT.lengthHint} label="About the position length" align="end" /></SortTh>
            </tr>
          </thead>
          <tbody>
            {#each ts.apply(tokens, tokenValue).slice(0, shown) as t, i (i)}
              <tr
                tabindex="0"
                data-testid="analysis-row"
                class:hot={hover === t}
                onmouseenter={() => (hover = t)}
                onmouseleave={() => (hover = null)}
                onfocus={() => (hover = t)}
                onblur={() => (hover = null)}
              >
                <td class="mono tok">{t.token}</td>
                <td class="mono">{t.type}</td>
                <td class="num mono">{t.position}</td>
                <td class="num mono">{t.start_offset}–{t.end_offset}</td>
                <td class="num mono">{t.position_length ?? ''}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if tokens.length > shown}
        <p class="muted more">
          {TEXT.tableShown({ shown, total: tokens.length })}
          <button type="button" data-testid="analysis-more" onclick={() => (shown += PAGE)}
            >{TEXT.showMore({ count: Math.min(PAGE, tokens.length - shown) })}</button
          >
        </p>
      {/if}
    {/if}
  {:else if current === 'strip'}
    {#if tokens.length === 0}
      <p class="muted">{TEXT.noTokens}</p>
    {:else}
      <ul class="strip" data-testid="analysis-strip">
        {#each tokens.slice(0, shown) as t, i (i)}
          <li>
            <button
              type="button"
              class="chip"
              class:hot={hover === t}
              data-testid="analysis-token"
              title={`${TEXT.type}: ${t.type}, ${TEXT.position}: ${t.position}, ${TEXT.offsets}: ${t.start_offset}–${t.end_offset}`}
              onmouseenter={() => (hover = t)}
              onmouseleave={() => (hover = null)}
              onfocus={() => (hover = t)}
              onblur={() => (hover = null)}
            >
              <span class="mono">{t.token}</span><sub>{t.position}</sub>
            </button>
          </li>
        {/each}
      </ul>
      {#if tokens.length > shown}
        <p class="muted more">
          {TEXT.tableShown({ shown, total: tokens.length })}
          <button type="button" onclick={() => (shown += PAGE)}
            >{TEXT.showMore({ count: Math.min(PAGE, tokens.length - shown) })}</button
          >
        </p>
      {/if}
    {/if}
  {:else if detail}
    <ol class="stages" data-testid="analysis-stages">
      {#each detail.char_filters as cf, i (i)}
        <li class="stage" data-testid="analysis-stage">
          <h3>{TEXT.charFilter({ name: cf.name })}</h3>
          {#each cf.filtered_text as text, n (n)}
            <p class="filtered">
              {#if cf.filtered_text.length > 1}<span class="muted">{TEXT.textShort({ index: n + 1 })}</span>{/if}
              <code class="mono" data-testid="analysis-filtered">{text}</code>
              <span class="badge" class:changed={text !== source}>{text !== source ? TEXT.textChanged : TEXT.textSame}</span>
            </p>
          {/each}
        </li>
      {/each}
      {#each stages as st (st.key)}
        <li class="stage" data-testid="analysis-stage">
          <h3>{st.title}</h3>
          {#if st.key === 'analyzer'}<p class="muted">{TEXT.builtinNote}</p>{/if}
          {#if st.tokens.length === 0}
            <p class="muted">{TEXT.stageEmpty}</p>
          {:else}
            <ul class="strip">
              {#each st.tokens as s, i (i)}
                <li>
                  <button
                    type="button"
                    class="chip"
                    class:changed={s.status === 'changed'}
                    class:added={s.status === 'added' && st.key.startsWith('filter')}
                    data-testid="analysis-stage-token"
                    data-status={s.status}
                    onmouseenter={() => (hover = s.token)}
                    onmouseleave={() => (hover = null)}
                    onfocus={() => (hover = s.token)}
                    onblur={() => (hover = null)}
                  >
                    <span class="mono">{s.token.token}</span><sub>{s.token.position}</sub>
                    {#if s.status === 'changed' && s.from !== undefined}
                      <small class="was">{TEXT.was({ from: s.from })}</small>
                    {:else if s.status === 'added' && st.key.startsWith('filter')}
                      <small class="was">{TEXT.added}</small>
                    {/if}
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
          {#if st.key.startsWith('filter')}
            <p class="removed" data-testid="analysis-removed">
              {#if st.removed.length > 0}
                <span class="muted">{TEXT.removed}:</span>
                {#each st.removed as r, i (i)}<s class="mono">{r.token}</s>{' '}{/each}
              {:else}
                <span class="muted">{TEXT.nothingRemoved}</span>
              {/if}
            </p>
          {/if}
        </li>
      {/each}
    </ol>
  {/if}

  <div class="sourcebox">
    <h3>{TEXT.source}<Hint text={TEXT.sourceHint} label="About the source text" /></h3>
    <p class="source mono" data-testid="analysis-source" lang="und">
      {#each segments as seg, i (i)}{#if seg.active}<mark data-testid="analysis-highlight">{seg.text}</mark>{:else if seg.covered}<span class="cov">{seg.text}</span>{:else}{seg.text}{/if}{/each}
    </p>
  </div>
</section>

<style>
  .result {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .summary {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 14px;
    align-items: center;
  }
  .muted {
    color: var(--text-muted);
  }
  .tabs {
    display: inline-flex;
    margin-left: auto;
    border: 1px solid var(--border);
    border-radius: 4px;
    overflow: hidden;
  }
  .tabs button {
    border: 0;
    border-right: 1px solid var(--border);
    background: var(--surface);
    color: var(--text);
    padding: 4px 10px;
    cursor: pointer;
    font: inherit;
  }
  .tabs button:last-child {
    border-right: 0;
  }
  .tabs button.on {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }
  .notice {
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--warn);
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
  }
  .tablewrap {
    overflow: auto;
    max-height: 60vh;
    border: 1px solid var(--border);
    border-radius: 4px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
  }
  table :global(th),
  td {
    padding: 3px 10px;
    text-align: left;
    border-bottom: 1px solid var(--row-border);
    white-space: nowrap;
  }
  table :global(th) {
    position: sticky;
    top: 0;
    background: var(--surface-2);
    font-weight: 600;
    z-index: 1;
  }
  .num {
    text-align: right;
  }
  .tok {
    font-weight: 600;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  tbody tr:hover,
  tbody tr.hot,
  tbody tr:focus-visible {
    background: var(--row-hover);
    outline: none;
  }
  tbody tr:focus-visible {
    box-shadow: inset 0 0 0 2px var(--accent);
  }
  .more button {
    margin-left: 8px;
  }
  .strip {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .chip {
    display: inline-flex;
    align-items: baseline;
    gap: 3px;
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    cursor: default;
  }
  .chip sub {
    color: var(--text-muted);
    font-size: 10px;
  }
  .chip.hot,
  .chip:hover,
  .chip:focus-visible {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .chip.changed {
    border-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 16%, var(--surface));
  }
  .chip.added {
    border-color: var(--ok);
    background: color-mix(in srgb, var(--ok) 16%, var(--surface));
  }
  .was {
    color: var(--text-muted);
    font-size: 11px;
    margin-left: 4px;
  }
  .stages {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .stage {
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
  }
  h3 {
    margin: 0 0 6px;
    font-size: 13px;
  }
  .filtered {
    margin: 2px 0;
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: baseline;
  }
  .filtered code {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .badge {
    font-size: 11px;
    padding: 0 6px;
    border-radius: 999px;
    border: 1px solid var(--border);
    color: var(--text-muted);
  }
  .badge.changed {
    border-color: var(--warn);
    color: var(--warn-text);
  }
  .removed {
    margin: 6px 0 0;
    font-size: 12.5px;
  }
  .removed s {
    margin-right: 6px;
    color: var(--error);
  }
  .sourcebox {
    border-top: 1px solid var(--border);
    padding-top: 8px;
  }
  .source {
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 30vh;
    overflow: auto;
  }
  .cov {
    text-decoration: underline dotted var(--text-muted);
    text-underline-offset: 3px;
  }
  mark {
    background: var(--accent-soft);
    color: var(--accent);
    outline: 1px solid var(--accent);
    border-radius: 2px;
    font-weight: 700;
  }
</style>
