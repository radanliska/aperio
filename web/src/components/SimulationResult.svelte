<script lang="ts">
  // What a template would give a new index: the settings (one row per key), the mappings, the aliases,
  // and the other templates that overlap. Used by both parts of the simulate panel.
  import type { TemplateRef } from '../api-types/TemplateRef';
  import { TableSort } from '../lib/tablesort.svelte';
  import { formatBody } from '../lib/templates';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    settings: 'Settings',
    mappings: 'Mappings',
    aliases: 'Aliases',
    overlapping: 'Overlapping templates (they match as well but lose)',
    noSettings: 'No settings.',
    noMappings: 'No mappings.',
    noAliases: 'No aliases.',
    priority: (p: number) => `priority ${p}`,
    key: 'Setting',
    value: 'Value',
  };

  interface Props {
    settings: Record<string, unknown>;
    mappings: unknown;
    aliases: unknown;
    overlapping: TemplateRef[];
  }

  let { settings, mappings, aliases, overlapping }: Props = $props();

  const settingRows = $derived(Object.entries(settings));
  const ts = new TableSort({ sort: 'key', dir: 'asc' });
  const isEmpty = (v: unknown) => typeof v !== 'object' || v === null || Object.keys(v).length === 0;
  const text = (v: unknown) => (typeof v === 'string' ? v : JSON.stringify(v));
</script>

<div class="result" data-testid="tpl-sim-result">
  <h4>{TEXT.settings}</h4>
  {#if settingRows.length === 0}
    <p class="muted">{TEXT.noSettings}</p>
  {:else}
    <table data-resize-exempt="dialog, drawer, popup or nested table" class="settings" data-testid="tpl-sim-settings">
      <thead>
        <tr><SortTh label={TEXT.key} {...ts.col('key')} /><SortTh label={TEXT.value} {...ts.col('value')} /></tr>
      </thead>
      <tbody>
        {#each ts.apply(settingRows, (r, k) => (k === 'key' ? r[0] : text(r[1])), (r) => r[0]) as [key, value] (key)}
          <tr><td class="mono">{key}</td><td class="mono">{text(value)}</td></tr>
        {/each}
      </tbody>
    </table>
  {/if}

  <h4>{TEXT.mappings}</h4>
  {#if isEmpty(mappings)}
    <p class="muted">{TEXT.noMappings}</p>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <pre class="json" tabindex="0" aria-label={TEXT.mappings} data-testid="tpl-sim-mappings">{formatBody(mappings)}</pre>
  {/if}

  <h4>{TEXT.aliases}</h4>
  {#if isEmpty(aliases)}
    <p class="muted">{TEXT.noAliases}</p>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <pre class="json" tabindex="0" aria-label={TEXT.aliases} data-testid="tpl-sim-aliases">{formatBody(aliases)}</pre>
  {/if}

  {#if overlapping.length > 0}
    <h4>{TEXT.overlapping}</h4>
    <ul class="overlap" data-testid="tpl-sim-overlapping">
      {#each overlapping as o (o.name)}
        <li>
          <span class="mono strong">{o.name}</span>
          <span class="mono muted">{o.index_patterns.join(', ')}</span>
          {#if o.priority !== null}<span class="muted">{TEXT.priority(o.priority)}</span>{/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .result {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  h4 {
    margin: 8px 0 0;
    font-size: 13px;
  }
  .muted {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .strong {
    font-weight: 600;
  }
  .settings {
    border-collapse: collapse;
    width: 100%;
    font-size: 12.5px;
  }
  .settings :global(th) {
    text-align: left;
    color: var(--text-muted);
    font-weight: 500;
    border-bottom: 1px solid var(--border);
    padding: 2px 6px;
  }
  .settings td {
    padding: 2px 6px;
    overflow-wrap: anywhere;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 50%, transparent);
  }
  .json {
    margin: 0;
    padding: 6px 8px;
    max-height: 14rem;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface);
    font: 12.5px/1.5 var(--mono);
  }
  .json:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  .overlap {
    margin: 0;
    padding-left: 18px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .overlap li {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
  }
</style>
