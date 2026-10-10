<script lang="ts">
  // The simulate panel of the template editor. Part 1: which template applies to an index name (the
  // generic preview of the Create index screen, over the templates stored in the cluster). Part 2: what
  // the body currently in the editor would give a new index, merged with its components.
  import type { TemplatePreview } from '../api-types/TemplatePreview';
  import type { TemplateSimulation } from '../api-types/TemplateSimulation';
  import { api } from '../lib/api';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SimulationResult from './SimulationResult.svelte';

  const TEXT = {
    title: 'Simulate',
    hint: 'Nothing is created. Elasticsearch merges the component templates and the template itself, the way it would for a new index.',
    hintLabel: 'About simulating',
    nameTitle: 'Which template applies to an index name',
    nameLabel: 'Index name',
    namePlaceholder: 'for example logs-app-2026.11',
    namePreview: 'Show',
    nameNote: 'This looks at the templates stored in the cluster, not at the text in the editor.',
    winner: (name: string, priority: number | null, patterns: string[]) =>
      `Template ${name} applies${priority === null ? '' : ` (priority ${priority})`}, patterns ${patterns.join(', ')}.`,
    unknownWinner: 'Some template applies, but its name could not be determined (listing templates needs a privilege).',
    thisTemplate: 'This is the template in the editor.',
    noMatch: 'No composable template matches this name.',
    bodyTitle: 'Simulate the body in the editor',
    bodyRun: 'Simulate',
    bodyDisabled: 'The body must be a valid JSON object first.',
    bodyNote: 'Uses the text in the editor, saved or not. Nothing is sent that changes the cluster.',
    working: 'Working…',
  };

  interface Props {
    apiBase: string;
    /** The text in the editor is a valid JSON object. */
    bodyOk: boolean;
    /** Returns the body in the editor. */
    getBody: () => Record<string, unknown> | null;
    /** The stored template being edited: the simulated body replaces it, so it does not clash with itself. */
    existingName?: string;
    /** The name in the editor, to tell "this template" in the preview. */
    currentName: string;
  }

  let { apiBase, bodyOk, getBody, existingName, currentName }: Props = $props();

  let indexName = $state('');
  let preview = $state<TemplatePreview | null>(null);
  let previewError = $state<unknown>(null);
  let previewBusy = $state(false);
  let simulation = $state<TemplateSimulation | null>(null);
  let simError = $state<unknown>(null);
  let simBusy = $state(false);
  let previewSeq = 0;
  let simSeq = 0;

  async function runPreview() {
    const name = indexName.trim();
    if (name === '') return;
    const seq = ++previewSeq;
    previewBusy = true;
    previewError = null;
    try {
      const p = await api.get<TemplatePreview>(`${apiBase}/index-template-preview`, { name });
      if (seq === previewSeq) preview = p;
    } catch (e) {
      if (seq === previewSeq) {
        preview = null;
        previewError = e;
      }
    } finally {
      if (seq === previewSeq) previewBusy = false;
    }
  }

  async function runSimulation() {
    const body = getBody();
    if (!body) return;
    const seq = ++simSeq;
    simBusy = true;
    simError = null;
    try {
      const path = `${apiBase}/template-simulate${existingName ? `?name=${encodeURIComponent(existingName)}` : ''}`;
      const r = await api.post<TemplateSimulation>(path, body);
      if (seq === simSeq) simulation = r;
    } catch (e) {
      if (seq === simSeq) {
        simulation = null;
        simError = e;
      }
    } finally {
      if (seq === simSeq) simBusy = false;
    }
  }
</script>

<section class="sim" aria-labelledby="tpl-sim-title" data-testid="tpl-sim">
  <h3 id="tpl-sim-title">{TEXT.title}<Hint text={TEXT.hint} label={TEXT.hintLabel} /></h3>

  <form
    class="part"
    onsubmit={(e) => {
      e.preventDefault();
      void runPreview();
    }}
  >
    <h4>{TEXT.nameTitle}</h4>
    <div class="row">
      <label class="grow">
        <span class="sr">{TEXT.nameLabel}</span>
        <input
          type="text"
          bind:value={indexName}
          placeholder={TEXT.namePlaceholder}
          autocomplete="off"
          spellcheck="false"
          aria-label={TEXT.nameLabel}
          data-testid="tpl-sim-name"
        />
      </label>
      <button type="submit" disabled={previewBusy || indexName.trim() === ''} data-testid="tpl-sim-name-run">
        {previewBusy ? TEXT.working : TEXT.namePreview}
      </button>
    </div>
    <p class="note">{TEXT.nameNote}</p>
    {#if previewError}<ErrorView error={previewError} compact />{/if}
    {#if preview}
      <div data-testid="tpl-sim-preview">
        {#if preview.template}
          <p class="winner" data-testid="tpl-sim-winner">
            {TEXT.winner(preview.template.name, preview.template.priority, preview.template.index_patterns)}
            {#if currentName !== '' && preview.template.name === currentName}<strong> {TEXT.thisTemplate}</strong>{/if}
          </p>
        {:else if preview.matched}
          <p class="winner">{TEXT.unknownWinner}</p>
        {:else}
          <p class="winner" data-testid="tpl-sim-nomatch">{TEXT.noMatch}</p>
        {/if}
        {#if preview.matched}
          <SimulationResult settings={preview.settings} mappings={preview.mappings} aliases={preview.aliases} overlapping={preview.overlapping} />
        {/if}
      </div>
    {/if}
  </form>

  <div class="part">
    <h4>{TEXT.bodyTitle}</h4>
    <div class="row">
      <button type="button" onclick={() => void runSimulation()} disabled={!bodyOk || simBusy} data-testid="tpl-sim-body-run">
        {simBusy ? TEXT.working : TEXT.bodyRun}
      </button>
      {#if !bodyOk}<span class="note" data-testid="tpl-sim-body-disabled">{TEXT.bodyDisabled}</span>{/if}
    </div>
    <p class="note">{TEXT.bodyNote}</p>
    {#if simError}<ErrorView error={simError} compact />{/if}
    {#if simulation}
      <div data-testid="tpl-sim-body-result">
        <SimulationResult settings={simulation.settings} mappings={simulation.mappings} aliases={simulation.aliases} overlapping={simulation.overlapping} />
      </div>
    {/if}
  </div>
</section>

<style>
  .sim {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  h3 {
    margin: 0;
    font-size: 15px;
  }
  h4 {
    margin: 0 0 4px;
    font-size: 13.5px;
  }
  .part {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 8px;
    border-top: 1px solid var(--border);
    min-width: 0;
  }
  .row {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .grow {
    flex: 1;
    min-width: 160px;
  }
  .grow input {
    width: 100%;
  }
  .note {
    margin: 0;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .winner {
    margin: 0 0 4px;
    overflow-wrap: anywhere;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
