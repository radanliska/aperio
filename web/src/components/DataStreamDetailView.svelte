<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  // One data stream: the facts of the stream and its backing indices (oldest first, the write index
  // marked). Each index name links to the index detail screen.
  import { untrack } from 'svelte';
  import type { DataStreamDetail } from '../api-types/DataStreamDetail';
  import { ApiError, api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { backingGeneration, retentionInfo, sortBacking, type BackingSortKey } from '../lib/datastreams';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { clusterHash } from '../lib/route';
  import { navigate } from '../lib/router.svelte';
  import DataStreamAssignDialog from './DataStreamAssignDialog.svelte';
  import DataStreamDeleteDialog from './DataStreamDeleteDialog.svelte';
  import IlmBulkDialog from './IlmBulkDialog.svelte';
  import DataStreamRolloverDialog from './DataStreamRolloverDialog.svelte';
  import ErrorView from './ErrorView.svelte';
  import HealthDot from './HealthDot.svelte';
  import RateChips from './RateChips.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    back: '← All data streams',
    loading: 'Loading the data stream…',
    notFound: 'This data stream was not found, or your account has no permission to see it.',
    summary: 'Data stream summary',
    facts: {
      status: 'Status',
      generation: 'Generation',
      template: 'Template',
      timestamp: 'Timestamp field',
      retention: 'Retention',
      size: 'Size',
      docs: 'Documents',
      kind: 'Kind',
    },
    kindSystem: 'system',
    kindHidden: 'hidden',
    kindNormal: 'regular',
    backingTitle: 'Backing indices',
    backingNote: 'Oldest first. The write index takes new documents.',
    columns: { name: 'Index', generation: 'Gen.', tier: 'Tier', policy: 'ILM policy', health: 'Health', size: 'Size', docs: 'Docs' },
    writeIndex: 'write index',
    openIndex: (n: string) => `Open index ${n}`,
    openPolicy: (n: string) => `Open the ILM policy ${n}`,
    exactBytes: (n: number) => `${formatInt(n)} bytes`,
    reload: 'Reload',
    assign: 'Assign indices',
    assignTitle: 'Add existing indices to this data stream',
    ilmPolicy: 'ILM policy…',
    ilmPolicyTitle: 'Change the ILM policy of all backing indices, after a preview of the impact',
    rollover: 'Roll over',
    rolloverTitle: 'Roll over: create a new write index',
    remove: 'Delete',
    removeTitle: 'Delete this data stream and all its backing indices',
  } as const;

  let { ctx, name }: { ctx: ClusterContext; name: string } = $props();

  const url = `${untrack(() => ctx.apiBase)}/data-streams/${encodeURIComponent(untrack(() => name))}`;
  let detail = $state.raw<DataStreamDetail | null>(null);
  let error = $state.raw<unknown>(null);
  let loading = $state(true);
  let controller: AbortController | undefined;

  async function load(silent = false) {
    controller?.abort();
    const c = new AbortController();
    controller = c;
    if (!silent) loading = true;
    try {
      // `rates`: the rates of the stream come with the detail (one cheap shared counter read); the server
      // leaves them out when the counters cannot be read, and the chips are then hidden.
      const d = await api.get<DataStreamDetail>(url, { rates: true }, c.signal);
      if (c.signal.aborted) return;
      detail = d;
      error = null;
    } catch (e) {
      if (c.signal.aborted) return;
      if (!silent || detail === null) error = e;
    } finally {
      if (!c.signal.aborted) loading = false;
    }
  }

  $effect(() => {
    untrack(() => void load());
    return () => controller?.abort();
  });

  $effect(() => {
    const ms = ctx.refreshMs;
    if (ms <= 0 || ctx.live.connection !== 'live') return;
    const id = setInterval(() => {
      if (!document.hidden) void load(true);
    }, ms);
    return () => clearInterval(id);
  });

  const retention = $derived(detail ? retentionInfo(detail.retention_kind, detail.retention, detail.ilm_policy) : null);
  const kind = $derived(detail ? (detail.system ? TEXT.kindSystem : detail.hidden ? TEXT.kindHidden : TEXT.kindNormal) : '');
  let backingSort = $state<{ sort: BackingSortKey | ''; dir: 'asc' | 'desc' }>({ sort: '', dir: 'asc' });
  const backing = $derived(detail ? sortBacking(detail.backing, backingSort.sort, backingSort.dir) : []);
  const HEADERS: { key: BackingSortKey; label: string; num?: boolean }[] = [
    { key: 'name', label: TEXT.columns.name },
    { key: 'generation', label: TEXT.columns.generation, num: true },
    { key: 'tier', label: TEXT.columns.tier },
    { key: 'policy', label: TEXT.columns.policy },
    { key: 'health', label: TEXT.columns.health },
    { key: 'size', label: TEXT.columns.size, num: true },
    { key: 'docs', label: TEXT.columns.docs, num: true },
  ];
  let assigning = $state(false);
  let rolling = $state(false);
  let policing = $state(false);
  let deleting = $state(false);
  const notFound = $derived(error instanceof ApiError && error.status === 404);
</script>

<div class="page" data-testid="ds-detail">
  <header class="head">
    <a class="back" href={clusterHash(ctx.id, 'datastreams')} data-testid="ds-back">{TEXT.back}</a>
    <div class="titleline">
      <h1 class="name" title={name}>{name}</h1>
      {#if detail}<HealthDot status={detail.status} />{/if}
      {#if detail && detail.rates_loaded}<RateChips {ctx} kind="datastream" name={detail.name} fixed={{ indexing: detail.indexing_per_s, search: detail.search_per_s }} />{/if}
      <span class="spacer"></span>
      {#if detail}
        <button type="button" onclick={() => (assigning = true)} title={TEXT.assignTitle} data-testid="ds-assign">{TEXT.assign}</button>
        <button type="button" onclick={() => (policing = true)} title={TEXT.ilmPolicyTitle} data-testid="ds-ilm-policy">{TEXT.ilmPolicy}</button>
        <button type="button" onclick={() => (rolling = true)} title={TEXT.rolloverTitle} data-testid="ds-rollover">{TEXT.rollover}</button>
        <button type="button" class="danger" onclick={() => (deleting = true)} title={TEXT.removeTitle} data-testid="ds-delete">{TEXT.remove}</button>
      {/if}
      <button type="button" onclick={() => void load()} disabled={loading}>{TEXT.reload}</button>
    </div>
    {#if detail && retention}
      <dl class="facts" aria-label={TEXT.summary}>
        <div><dt>{TEXT.facts.status}</dt><dd data-testid="ds-fact-status">{detail.status}</dd></div>
        <div><dt>{TEXT.facts.generation}</dt><dd data-testid="ds-fact-generation">{formatInt(detail.generation)}</dd></div>
        <div><dt>{TEXT.facts.template}</dt><dd class="mono" data-testid="ds-fact-template">{detail.template ?? EM_DASH}</dd></div>
        <div><dt>{TEXT.facts.timestamp}</dt><dd class="mono" data-testid="ds-fact-timestamp">{detail.timestamp_field}</dd></div>
        <div>
          <dt>{TEXT.facts.retention}</dt>
          <dd data-testid="ds-fact-retention">
            {#if retention.badge}<span class="badge">{retention.badge}</span> {/if}<span class:mono={retention.kind === 'ilm'}>{retention.text}</span>
          </dd>
        </div>
        <div>
          <dt>{TEXT.facts.size}</dt>
          <dd data-testid="ds-fact-size" title={detail.size_bytes === null ? undefined : TEXT.exactBytes(detail.size_bytes)}>{formatBytes(detail.size_bytes)}</dd>
        </div>
        <div><dt>{TEXT.facts.docs}</dt><dd data-testid="ds-fact-docs">{detail.docs === null ? EM_DASH : formatInt(detail.docs)}</dd></div>
        <div><dt>{TEXT.facts.kind}</dt><dd data-testid="ds-fact-kind">{kind}</dd></div>
      </dl>
    {/if}
  </header>

  {#if error}
    {#if notFound}
      <p class="state" role="status" data-testid="ds-unreachable">{TEXT.notFound}</p>
    {:else}
      <ErrorView {error} onretry={() => void load()} />
    {/if}
  {:else if !detail}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    <section class="backing" aria-labelledby="ds-backing-title">
      <h2 id="ds-backing-title">{TEXT.backingTitle}</h2>
      <p class="note">{TEXT.backingNote}</p>
      <div class="wrap">
        <table use:resizableTable={{ id: 'datastream.backing' }} data-testid="ds-backing">
          <thead>
            <tr>
              {#each HEADERS as h (h.key)}
                <SortTh label={h.label} key={h.key} kind={h.num ? 'number' : 'text'} sort={backingSort.sort} dir={backingSort.dir} onsort={(n) => (backingSort = n as typeof backingSort)} />
              {/each}
            </tr>
          </thead>
          <tbody>
            {#each backing as b (b.name)}
              <tr class:write={b.write_index}>
                <td>
                  <span class="mono"><EntityLink cluster={ctx.id} kind="index" name={b.name} title={TEXT.openIndex(b.name)} testid="ds-index-link" /></span>
                  {#if b.write_index}<span class="badge write-badge" data-testid="ds-write-index">{TEXT.writeIndex}</span>{/if}
                </td>
                <td class="num">{backingGeneration(b.name) ?? EM_DASH}</td>
                <td>{b.tier ?? EM_DASH}</td>
                <td class="mono">{#if b.ilm_policy}<EntityLink cluster={ctx.id} kind="ilm-policy" name={b.ilm_policy} title={TEXT.openPolicy(b.ilm_policy)} testid="ds-policy-link" />{:else}{EM_DASH}{/if}</td>
                <td><HealthDot status={b.health} /></td>
                <td class="num" title={b.size_bytes === null ? undefined : TEXT.exactBytes(b.size_bytes)}>{formatBytes(b.size_bytes)}</td>
                <td class="num">{b.docs === null ? EM_DASH : formatInt(b.docs)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    </section>
  {/if}
</div>

{#if policing && detail}
  <IlmBulkDialog {ctx} target={{ data_stream: detail.name }} count={detail.backing.length} onclose={() => (policing = false)} ondone={() => void load(true)} />
{/if}

{#if rolling && detail}
  <DataStreamRolloverDialog apiBase={ctx.apiBase} stream={detail.name} onclose={() => (rolling = false)} ondone={() => void load(true)} />
{/if}

{#if deleting && detail}
  <DataStreamDeleteDialog
    apiBase={ctx.apiBase}
    stream={detail.name}
    indices={detail.backing.length}
    docs={detail.docs}
    sizeBytes={detail.size_bytes}
    onclose={() => (deleting = false)}
    ondone={() => {
      navigate(clusterHash(ctx.id, 'datastreams'));
    }}
  />
{/if}

{#if assigning && detail}
  <DataStreamAssignDialog
    apiBase={ctx.apiBase}
    stream={detail.name}
    policy={detail.ilm_policy}
    onclose={() => (assigning = false)}
    ondone={() => void load(true)}
  />
{/if}

<style>
  .page {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .head {
    padding: 10px 16px 6px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .back {
    font-size: 13px;
    width: fit-content;
  }
  .titleline {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .name {
    font-family: var(--mono);
    font-size: 18px;
    overflow-wrap: anywhere;
    margin: 0;
  }
  .spacer {
    flex: 1;
  }
  button.danger {
    color: var(--error);
  }
  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 24px;
    margin: 0;
  }
  .facts div {
    display: flex;
    gap: 6px;
    align-items: baseline;
  }
  .facts dt {
    color: var(--text-muted);
    font-size: 12px;
  }
  .facts dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  .backing {
    padding: 8px 16px 16px;
  }
  h2 {
    font-size: 15px;
    margin: 0 0 2px;
  }
  .note {
    margin: 0 0 8px;
    color: var(--text-muted);
    font-size: 13px;
  }
  .wrap {
    overflow-x: auto;
  }
  table {
    border-collapse: collapse;
    min-width: 640px;
    width: 100%;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 4px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  table :global(th) {
    color: var(--text-muted);
    font-weight: 600;
    font-size: 12px;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  tr.write {
    background: color-mix(in srgb, var(--accent) 8%, transparent);
  }
  .badge {
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 8px;
    font-size: 11px;
    line-height: 16px;
    color: var(--accent);
    border-color: color-mix(in srgb, var(--accent) 50%, var(--border));
  }
  .write-badge {
    margin-left: 8px;
  }
</style>
