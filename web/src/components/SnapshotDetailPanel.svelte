<script lang="ts">
  import Loading from './Loading.svelte';
  // The details of one snapshot in a drawer at the right edge: state, times, shards, why it
  // failed, the failed shards, the metadata, and the indices. Escape closes it.
  import type { SnapshotDetail } from '../api-types/SnapshotDetail';
  import { aliasErrorText } from '../lib/aliases';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { EM_DASH, formatDateTime, formatInt } from '../lib/format';
  import { formatElapsed } from '../lib/snapshots';
  import JsonEditor from './JsonEditor.svelte';
  import StateBadge from './StateBadge.svelte';

  const TEXT = {
    label: (name: string) => `Details of snapshot ${name}`,
    close: 'Close',
    loading: 'Loading the details…',
    restore: 'Restore',
    remove: 'Delete',
    uuid: 'UUID',
    version: 'Elasticsearch version',
    started: 'Started',
    ended: 'Ended',
    duration: 'Duration',
    globalState: 'Cluster state included',
    yes: 'yes',
    no: 'no',
    shards: 'Shards',
    shardsText: (total: number | null, ok: number | null, failed: number | null) =>
      `${total === null ? EM_DASH : formatInt(total)} in all, ${ok === null ? EM_DASH : formatInt(ok)} saved, ${failed === null ? EM_DASH : formatInt(failed)} failed`,
    reason: 'Reason',
    failures: (shown: number, total: number) => `Failed shards (${shown === total ? formatInt(total) : `first ${formatInt(shown)} of ${formatInt(total)}`})`,
    failureLine: (index: string | null, shard: number | null, node: string | null) =>
      `${index ?? EM_DASH}${shard === null ? '' : ` [${shard}]`}${node ? ` on ${node}` : ''}`,
    metadata: 'Metadata',
    metadataLabel: 'Snapshot metadata',
    indices: (shown: number, total: number) => (shown === total ? `Indices (${formatInt(total)})` : `Indices (first ${formatInt(shown)} of ${formatInt(total)})`),
    noIndices: 'This snapshot holds no indices.',
    dataStreams: 'Data streams',
    features: 'Feature states',
  };

  interface Props {
    apiBase: string;
    repo: string;
    name: string;
    onclose: () => void;
    onrestore: (name: string) => void;
    ondelete: (name: string) => void;
  }

  let { apiBase, repo, name, onclose, onrestore, ondelete }: Props = $props();

  let detail = $state.raw<SnapshotDetail | null>(null);
  let error = $state('');

  $effect(() => {
    const ac = new AbortController();
    detail = null;
    error = '';
    api
      .get<SnapshotDetail>(`${apiBase}/repositories/${encodeURIComponent(repo)}/snapshots/${encodeURIComponent(name)}`, undefined, ac.signal)
      .then((d) => {
        if (!ac.signal.aborted) detail = d;
      })
      .catch((e: unknown) => {
        if (!ac.signal.aborted) error = aliasErrorText(e);
      });
    return () => ac.abort();
  });

  // The sentences that explain these two buttons are in the toolbar of the snapshot list (same ids).
  const restoreGate = $derived(access.gate('snapshots.restore'));
  const deleteGate = $derived(access.gate('snapshots.delete'));

  let root = $state<HTMLElement>();
  $effect(() => {
    void name;
    root?.focus();
  });

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<div class="drawer" role="dialog" aria-modal="false" bind:this={root} tabindex="-1" aria-label={TEXT.label(name)} onkeydown={onKeydown} data-testid="snap-detail">
  <header>
    <h2 class="mono" title={name}>{name}</h2>
    <button type="button" class="x" aria-label={TEXT.close} onclick={onclose} data-testid="snap-detail-close">&times;</button>
  </header>
  {#if error}
    <p class="bad" role="alert" data-testid="snap-detail-error">{error}</p>
  {:else if detail === null}
    <div class="muted"><Loading text={TEXT.loading} /></div>
  {:else}
    {@const d = detail}
    <div class="acts">
      <StateBadge state={d.state} />
      <button
        type="button"
        class="mini"
        disabled={restoreGate.disabled}
        aria-describedby={restoreGate.describedby}
        title={restoreGate.reason}
        onclick={() => onrestore(name)}
        data-testid="snap-detail-restore">{TEXT.restore}</button
      >
      <button
        type="button"
        class="mini danger"
        disabled={deleteGate.disabled}
        aria-describedby={deleteGate.describedby}
        title={deleteGate.reason}
        onclick={() => ondelete(name)}
        data-testid="snap-detail-delete">{TEXT.remove}</button
      >
    </div>
    <dl>
      <dt>{TEXT.uuid}</dt><dd class="mono">{d.uuid}</dd>
      <dt>{TEXT.version}</dt><dd>{d.version ?? EM_DASH}</dd>
      <dt>{TEXT.started}</dt><dd>{formatDateTime(d.start_time)}</dd>
      <dt>{TEXT.ended}</dt><dd>{d.end_time === null ? EM_DASH : formatDateTime(d.end_time)}</dd>
      <dt>{TEXT.duration}</dt><dd>{formatElapsed(d.duration_ms)}</dd>
      <dt>{TEXT.globalState}</dt><dd>{d.include_global_state === null ? EM_DASH : d.include_global_state ? TEXT.yes : TEXT.no}</dd>
      <dt>{TEXT.shards}</dt><dd data-testid="snap-detail-shards">{TEXT.shardsText(d.shards.total, d.shards.successful, d.shards.failed)}</dd>
    </dl>
    {#if d.reason}
      <h3>{TEXT.reason}</h3>
      <p class="bad" data-testid="snap-detail-reason">{d.reason}</p>
    {/if}
    {#if d.failures.length > 0}
      <h3>{TEXT.failures(d.failures.length, d.failures_total)}</h3>
      <ul class="failures" data-testid="snap-detail-failures">
        {#each d.failures as f, i (i)}
          <li>
            <span class="mono">{TEXT.failureLine(f.index, f.shard, f.node_id)}</span>
            {#if f.reason}<span class="why">{f.reason}</span>{/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if d.metadata}
      <h3>{TEXT.metadata}</h3>
      <JsonEditor value={JSON.stringify(d.metadata, null, 2)} readOnly ariaLabel={TEXT.metadataLabel} height="6rem" testid="snap-detail-metadata" />
    {/if}
    <h3>{TEXT.indices(d.indices.length, d.indices_total)}</h3>
    {#if d.indices.length === 0}
      <p class="muted">{TEXT.noIndices}</p>
    {:else}
      <ul class="indices" data-testid="snap-detail-indices">
        {#each d.indices as i (i)}<li class="mono">{i}</li>{/each}
      </ul>
    {/if}
    {#if d.data_streams.length > 0}
      <h3>{TEXT.dataStreams}</h3>
      <p class="mono">{d.data_streams.join(', ')}</p>
    {/if}
    {#if d.feature_states.length > 0}
      <h3>{TEXT.features}</h3>
      <p class="mono">{d.feature_states.join(', ')}</p>
    {/if}
  {/if}
</div>

<style>
  .drawer {
    width: min(420px, 100%);
    flex: none;
    border-left: 1px solid var(--border);
    background: var(--surface);
    padding: 10px 14px;
    overflow: auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  @media (max-width: 760px) {
    .drawer {
      position: absolute;
      inset: 0 0 0 auto;
      width: min(420px, 100%);
      box-shadow: -8px 0 24px rgba(0, 0, 0, 0.25);
      z-index: 5;
    }
  }
  .drawer:focus {
    outline: none;
  }
  header {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  h2 {
    font-size: 15px;
    margin: 0;
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  h3 {
    margin: 6px 0 0;
    font-size: 13px;
    color: var(--text-muted);
  }
  .x {
    font-size: 20px;
    line-height: 1;
    padding: 0 8px;
  }
  .acts {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .mini {
    padding: 0 8px;
    font-size: 12px;
    line-height: 20px;
  }
  .mini.danger {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 3px 12px;
    margin: 0;
    font-size: 13px;
  }
  dt {
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .bad {
    color: var(--error);
    margin: 0;
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--text-muted);
    margin: 0;
  }
  .failures,
  .indices {
    margin: 0;
    padding-left: 18px;
    max-height: 12rem;
    overflow: auto;
    font-size: 12.5px;
  }
  .why {
    display: block;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
</style>
