<script lang="ts">
  import Loading from './Loading.svelte';
  // "Start from": nothing, a copy of an existing index (settings and mappings, without the keys
  // Elasticsearch fills in itself), or the index template that would apply to the typed name.
  import { onDestroy } from 'svelte';
  import type { IndexDefinition } from '../api-types/IndexDefinition';
  import type { TemplatePreview } from '../api-types/TemplatePreview';
  import { api } from '../lib/api';
  import {
    applyDefinition,
    applyPreview,
    nameProblems,
    previewHasContent,
    type CreateForm,
    type StartFrom,
  } from '../lib/createindex';
  import { clusterHash } from '../lib/route';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import IndexCombobox from './IndexCombobox.svelte';

  const TEXT = {
    legend: 'Start from',
    hint: 'Fill the form from something that exists instead of starting empty. Nothing is created until you have reviewed the request.',
    options: {
      none: 'Nothing: start empty',
      index: 'Copy an existing index',
      template: 'The template that would apply',
    } satisfies Record<StartFrom, string>,
    source: 'Index to copy',
    sourcePlaceholder: 'Type to search the indices',
    load: 'Replace the form with this index',
    loading: 'Reading the index…',
    loadFailed: 'The index could not be read',
    loaded: (p: { name: string; removed: number }) =>
      `Copied the settings and mappings of ${p.name}.${p.removed > 0 ? ` ${p.removed} ${p.removed === 1 ? 'setting' : 'settings'} that Elasticsearch sets itself (uuid, creation date and the like) ${p.removed === 1 ? 'was' : 'were'} left out.` : ''} Its aliases are not copied.`,
    templateNeedsName: 'Type a valid index name above to see which template applies to it.',
    templateLoading: 'Asking Elasticsearch which template applies…',
    templateFailed: 'The template preview failed',
    noTemplate: (name: string) =>
      `No index template matches ${name}. The index gets the Elasticsearch defaults (1 shard, 1 replica) plus what you enter here.`,
    matched: (p: { name: string; template: string; priority: string; patterns: string }) =>
      `The template ${p.template} (${p.priority}, patterns ${p.patterns}) applies to ${p.name}.`,
    matchedUnknown: (name: string) =>
      `A template applies to ${name}, but its name could not be read (listing templates needs a privilege your account lacks).`,
    priority: (n: number | null) => (n === null ? 'no priority' : `priority ${n}`),
    overlapping: (names: string) => `Also matching, with lower priority: ${names}.`,
    contents: (p: { settings: number; fields: number; aliases: number }) =>
      `It brings ${p.settings} ${p.settings === 1 ? 'setting' : 'settings'}, ${p.fields} mapped ${p.fields === 1 ? 'field' : 'fields'}, and ${p.aliases} ${p.aliases === 1 ? 'alias' : 'aliases'}.`,
    note: 'Even without copying, the template still applies when the index is created, with what you enter here on top of it.',
    copy: 'Copy the template into the form',
    copied: 'Copied the settings, mappings, and aliases of the template into the form.',
    manage: 'Templates are managed on the Templates screen.',
    manageLink: 'Open the Templates screen',
  };

  interface Props {
    apiBase: string;
    clusterId: string;
    startFrom: StartFrom;
    source: string;
    form: CreateForm;
    /** The form after a copy; the parent keeps the JSON text in step. */
    oncopy: (next: CreateForm) => void;
  }

  let { apiBase, clusterId, startFrom = $bindable(), source = $bindable(), form, oncopy }: Props = $props();

  // ---- copy an existing index ----
  let loading = $state(false);
  let loadError = $state<unknown>(null);
  let loadedNote = $state('');

  async function load() {
    const name = source.trim();
    if (name === '') return;
    loading = true;
    loadError = null;
    loadedNote = '';
    try {
      const def = await api.get<IndexDefinition>(`${apiBase}/indices/${encodeURIComponent(name)}/definition`);
      oncopy(applyDefinition(form, def));
      loadedNote = TEXT.loaded({ name, removed: def.removed_keys.length });
    } catch (e) {
      loadError = e;
    } finally {
      loading = false;
    }
  }

  // ---- the template that would apply ----
  let preview = $state.raw<TemplatePreview | null>(null);
  let previewFor = $state('');
  let previewLoading = $state(false);
  let previewError = $state<unknown>(null);
  let copiedNote = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined;
  let controller: AbortController | undefined;

  const typed = $derived(form.name.trim());
  const nameOk = $derived(typed !== '' && nameProblems(typed).length === 0);

  $effect(() => {
    const name = typed;
    const wanted = startFrom === 'template' && nameOk;
    clearTimeout(timer);
    controller?.abort();
    if (!wanted) {
      preview = null;
      previewError = null;
      previewLoading = false;
      return;
    }
    previewLoading = true;
    timer = setTimeout(async () => {
      const mine = (controller = new AbortController());
      try {
        const res = await api.get<TemplatePreview>(`${apiBase}/index-template-preview`, { name }, mine.signal);
        if (mine.signal.aborted) return;
        preview = res;
        previewFor = name;
        previewError = null;
      } catch (e) {
        if (!mine.signal.aborted) {
          preview = null;
          previewError = e;
        }
      } finally {
        if (!mine.signal.aborted) previewLoading = false;
      }
    }, 350);
  });

  onDestroy(() => {
    clearTimeout(timer);
    controller?.abort();
  });

  const size = (v: unknown): number => (typeof v === 'object' && v !== null ? Object.keys(v).length : 0);
  function fieldCount(m: unknown): number {
    let n = 0;
    const walk = (node: unknown) => {
      if (typeof node !== 'object' || node === null) return;
      const props = (node as { properties?: unknown }).properties;
      if (typeof props === 'object' && props !== null) {
        for (const child of Object.values(props)) {
          n += 1;
          walk(child);
        }
      }
    };
    walk(m);
    return n;
  }

  function copyTemplate() {
    if (!preview) return;
    oncopy(applyPreview(form, preview));
    copiedNote = TEXT.copied;
  }

  $effect(() => {
    void preview;
    copiedNote = '';
  });
</script>

<fieldset class="start" data-testid="create-start">
  <legend>{TEXT.legend}<Hint text={TEXT.hint} label="About starting from something" /></legend>
  <div class="options" role="radiogroup" aria-label={TEXT.legend}>
    {#each ['none', 'index', 'template'] as const as option (option)}
      <label class="opt">
        <input type="radio" name="create-start" value={option} bind:group={startFrom} data-testid="create-start-{option}" />
        {TEXT.options[option]}
      </label>
    {/each}
  </div>

  {#if startFrom === 'index'}
    <div class="panel" data-testid="create-copy">
      <div class="pick">
        <IndexCombobox bind:value={source} {apiBase} label={TEXT.source} placeholder={TEXT.sourcePlaceholder} testid="create-source" />
        <button type="button" disabled={source.trim() === '' || loading} onclick={load} data-testid="create-copy-load">{loading ? TEXT.loading : TEXT.load}</button>
      </div>
      {#if loadError}
        <ErrorView error={loadError} compact />
      {:else if loadedNote}
        <p class="note" role="status" data-testid="create-copy-note">{loadedNote}</p>
      {/if}
    </div>
  {:else if startFrom === 'template'}
    <div class="panel" data-testid="create-template" aria-live="polite">
      {#if !nameOk}
        <p class="note" data-testid="create-template-state">{TEXT.templateNeedsName}</p>
      {:else if previewError}
        <ErrorView error={previewError} compact />
      {:else if previewLoading || preview === null}
        <p class="note" data-testid="create-template-state"><Loading text={TEXT.templateLoading} /></p>
      {:else if !preview.matched}
        <p class="note" data-testid="create-template-none">{TEXT.noTemplate(previewFor)}</p>
      {:else}
        {@const p = preview}
        <p class="note" data-testid="create-template-match">
          {#if p.template}
            {TEXT.matched({ name: previewFor, template: p.template.name, priority: TEXT.priority(p.template.priority), patterns: p.template.index_patterns.join(', ') })}
          {:else}
            {TEXT.matchedUnknown(previewFor)}
          {/if}
        </p>
        {#if p.overlapping.length > 0}
          <p class="note" data-testid="create-template-overlap">{TEXT.overlapping(p.overlapping.map((o) => o.name).join(', '))}</p>
        {/if}
        <p class="note" data-testid="create-template-contents">{TEXT.contents({ settings: size(p.settings), fields: fieldCount(p.mappings), aliases: size(p.aliases) })}</p>
        <p class="note muted">{TEXT.note}</p>
        <div class="row">
          <button type="button" disabled={!previewHasContent(p)} onclick={copyTemplate} data-testid="create-template-copy">{TEXT.copy}</button>
          <span class="muted">{TEXT.manage} <a href={clusterHash(clusterId, 'templates')}>{TEXT.manageLink}</a></span>
        </div>
        {#if copiedNote}
          <p class="note" role="status" data-testid="create-template-copied">{copiedNote}</p>
        {/if}
      {/if}
    </div>
  {/if}
</fieldset>

<style>
  fieldset {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 8px 12px 12px;
    margin: 0;
    min-width: 0;
  }
  legend {
    padding: 0 6px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .options {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 18px;
  }
  .opt {
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
  }
  .panel {
    margin-top: 10px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .pick {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: flex-start;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 14px;
    align-items: center;
  }
  .note {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
</style>
