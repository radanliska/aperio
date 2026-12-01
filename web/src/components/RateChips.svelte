<script lang="ts">
  // Two small chips with the indexing and search rate of the cluster, of one node, or of one
  // index. One cheap request per refresh; nothing is shown when the account may not read the
  // counters. Rates are sampled while someone watches, so the first sample shows dashes.
  import { untrack } from 'svelte';
  import type { IndexRateResponse } from '../api-types/IndexRateResponse';
  import type { RatesResponse } from '../api-types/RatesResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatDocsRate, formatQueryRate, indexRatePath, WAIT_NOTE } from '../lib/rates';
  import Hint from './Hint.svelte';

  // `datastream` does not load anything: the data stream detail already carries the rates of its stream
  // (from the same counters as Rates) and passes them in `fixed`; nothing is shown without them.
  let {
    ctx,
    kind,
    name = '',
    fixed,
  }: { ctx: ClusterContext; kind: 'cluster' | 'node' | 'index' | 'datastream'; name?: string; fixed?: { indexing: number | null; search: number | null } | null } = $props();

  const TEXT = {
    indexing: 'Indexing',
    search: 'Search',
    hint: 'Sampled while someone watches, so approximate. Rates appear after the second refresh. Indexing counts every copy of a document (primary and replica); the split is not available.',
    hintLabel: 'About rates',
    streamHint:
      'Summed over the backing indices of the stream, from the same sampled counters as Rates, so approximate; they appear after the second refresh. Indexing counts every copy of a document. A backing index that was renamed or restored under another name is not attributed to the stream.',
  };

  const apiBase = untrack(() => ctx.apiBase);
  let indexing = $state<number | null>(null);
  let search = $state<number | null>(null);
  let shown = $state(false);
  let controller: AbortController | null = null;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    try {
      if (kind === 'index') {
        const r = await api.get<IndexRateResponse>(`${apiBase}/${indexRatePath(name)}`, undefined, mine.signal);
        if (controller !== mine) return;
        indexing = r.indexing_per_s;
        search = r.search_per_s;
        shown = r.found;
      } else {
        const r = await api.get<RatesResponse>(`${apiBase}/rates`, undefined, mine.signal);
        if (controller !== mine) return;
        if (kind === 'cluster') {
          indexing = r.totals.indexing_per_s;
          search = r.totals.search_per_s;
          shown = true;
        } else {
          const n = r.nodes.find((x) => x.node === name);
          indexing = n?.indexing_per_s ?? null;
          search = n?.search_per_s ?? null;
          shown = n !== undefined;
        }
      }
    } catch {
      if (!mine.signal.aborted) shown = false;
    }
  }

  $effect(() => {
    if (kind === 'datastream' || (kind !== 'cluster' && name === '')) return;
    untrack(() => void load());
    return () => controller?.abort();
  });
  $effect(() => {
    if (kind === 'datastream' || (kind !== 'cluster' && name === '')) return;
    return followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void load(), 2000);
  });
</script>

{#if kind === 'datastream' ? fixed : shown}
  {@const ix = kind === 'datastream' ? (fixed?.indexing ?? null) : indexing}
  {@const sr = kind === 'datastream' ? (fixed?.search ?? null) : search}
  <span class="chips" data-testid="rate-chips-{kind}">
    <span class="chip" title={ix === null ? WAIT_NOTE : undefined}><span class="lbl">{TEXT.indexing}</span> <strong>{formatDocsRate(ix)}</strong></span>
    <span class="chip" title={sr === null ? WAIT_NOTE : undefined}><span class="lbl">{TEXT.search}</span> <strong>{formatQueryRate(sr)}</strong></span>
    <Hint text={kind === 'datastream' ? TEXT.streamHint : TEXT.hint} label={TEXT.hintLabel} />
  </span>
{/if}

<style>
  .chips {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .chip {
    display: inline-flex;
    gap: 5px;
    align-items: baseline;
    padding: 1px 9px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }
  .lbl {
    color: var(--text-muted);
  }
</style>
