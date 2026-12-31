<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  import type { SlowlogThresholdsResponse } from '../api-types/SlowlogThresholdsResponse';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { clusterHash } from '../lib/route';
  import { checkThresholdIndex, thresholdOn, thresholdRows, thresholdText } from '../lib/searchanalysis';
  import { TableSort } from '../lib/tablesort.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    title: 'Slow-log thresholds of an index',
    hint: 'A search is written to the slow log of a shard when it takes longer than the threshold of a level. The thresholds are index settings; -1 (the default) switches a level off. Aperio only reads them here: changing them goes through the index settings editor, with its review and confirmation.',
    hintLabel: 'About slow-log thresholds',
    index: 'Index',
    placeholder: 'Exact index name',
    show: 'Show thresholds',
    loading: 'Reading the settings…',
    edit: 'Edit in index settings',
    editTitle: 'Open the settings editor of this index: add the keys above, with a review before anything is sent',
    cols: { key: 'Setting', value: 'Current value', source: 'Source', example: 'Example' },
    explicit: 'set on the index',
    dflt: 'default',
    table: 'Search slow-log thresholds',
    allOff: 'All levels are off for this index, so its searches are never written to the slow log.',
    howTo: 'Open the index settings editor and add the keys you need, for example the four query levels with the example values; the review shows what will be sent before anything changes.',
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  let index = $state('');
  let shown = $state('');
  let problem = $state<string | null>(null);
  let data = $state.raw<SlowlogThresholdsResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;

  const rows = $derived(data ? thresholdRows(data) : []);
  // The keys come in the order of the slow log (warn, info, debug, trace); no column chosen keeps it.
  const ts = new TableSort({ sort: '', dir: 'asc' });
  const allOff = $derived(data !== null && rows.every((r) => !thresholdOn(r.value)));

  async function load(): Promise<void> {
    const name = index.trim();
    problem = checkThresholdIndex(name);
    if (problem) return;
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    error = null;
    try {
      const r = await api.get<SlowlogThresholdsResponse>(`${apiBase}/searchanalysis/slowlog-thresholds`, { index: name }, mine.signal);
      if (controller !== mine) return;
      data = r;
      shown = name;
    } catch (e) {
      if (mine.signal.aborted) return;
      data = null;
      shown = '';
      error = e;
    } finally {
      if (controller === mine) loading = false;
    }
  }

  function onsubmit(e: SubmitEvent): void {
    e.preventDefault();
    void load();
  }
</script>

<section class="thr" data-testid="slowlog-thresholds">
  <h2 class="sec">{TEXT.title} <Hint text={TEXT.hint} label={TEXT.hintLabel} /></h2>
  <form class="toolbar" {onsubmit}>
    <label>
      {TEXT.index}
      <input type="text" bind:value={index} placeholder={TEXT.placeholder} spellcheck="false" autocomplete="off" aria-invalid={problem ? 'true' : undefined} data-testid="thresholds-index" />
    </label>
    <button type="submit" disabled={loading} data-testid="thresholds-show">{TEXT.show}</button>
  </form>
  {#if problem}<p class="note problem" role="alert" data-testid="thresholds-problem">{problem}</p>{/if}
  {#if loading}<p class="note"><Loading text={TEXT.loading} /></p>{/if}
  {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}

  {#if data}
    <div class="scroll">
      <table data-resize-exempt="dialog, drawer, popup or nested table" aria-label={TEXT.table} data-testid="thresholds-table">
        <thead>
          <tr>
            <SortTh label={TEXT.cols.key} {...ts.col('key')} />
            <SortTh label={TEXT.cols.value} {...ts.col('value', 'duration')} />
            <SortTh label={TEXT.cols.source} {...ts.col('source')} />
            <SortTh label={TEXT.cols.example} {...ts.col('example')} />
          </tr>
        </thead>
        <tbody>
          {#each ts.apply(rows, (r, k) => (k === 'key' ? r.key : k === 'value' ? thresholdText(r) : k === 'source' ? (r.explicit ? TEXT.explicit : TEXT.dflt) : r.example), (r) => r.key) as r (r.key)}
            <tr data-testid="threshold-row">
              <td class="mono wrap">{r.key}</td>
              <td class="mono">{thresholdText(r)}</td>
              <td>{r.explicit ? TEXT.explicit : TEXT.dflt}</td>
              <td class="mono">{r.example}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if allOff}<p class="note" data-testid="thresholds-all-off">{TEXT.allOff}</p>{/if}
    <p class="note">{TEXT.howTo}</p>
    <p class="note">
      <a class="editlink" href={entityHref(ctx.id, 'index', shown, 'settings')} title={TEXT.editTitle} data-testid="thresholds-edit">{TEXT.edit}</a>
    </p>
  {/if}
</section>

<style>
  .thr {
    margin-top: 12px;
    border-top: 1px solid var(--border);
    padding-bottom: 16px;
  }
  .thr input {
    min-width: 18rem;
  }
  .problem {
    color: var(--error);
  }
  .editlink {
    color: var(--accent);
  }
</style>
