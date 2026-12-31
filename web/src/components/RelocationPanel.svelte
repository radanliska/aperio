<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import type { AllocationRow } from '../api-types/AllocationRow';
  import type { ExplainResponse } from '../api-types/ExplainResponse';
  import AllocationDetail from './AllocationDetail.svelte';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import {
    FACT_LABELS,
    REASON_HELP,
    blockingDeciders,
    decisionClass,
    type PanelTarget,
    explainTitle,
    formatDuration,
    formatProgress,
    progressOf,
    reasonLabel,
  } from '../lib/relocating';
  import { clusterHash } from '../lib/route';
  import ErrorView from './ErrorView.svelte';
  import ProgressBar from './ProgressBar.svelte';

  interface Props {
    ctx: ClusterContext;
    target: PanelTarget;
    /** Why the planned move has not started (the Allocation screen's row), when it is known. */
    reason?: AllocationRow | null;
    onclose: () => void;
  }

  let { ctx, target, reason = null, onclose }: Props = $props();

  const index = $derived(target.kind === 'active' ? target.row.index : target.move.index);
  const shard = $derived(target.kind === 'active' ? target.row.shard : target.move.shard);
  const from = $derived(target.kind === 'active' ? target.row.source_node : target.move.from);
  const to = $derived(target.kind === 'active' ? target.row.target_node : target.move.to);
  const key = $derived(`${target.kind}|${index}|${shard}|${from ?? ''}|${to ?? ''}`);
  const row = $derived(target.kind === 'active' ? target.row : null);

  // The server tells which copy moves when it knows (the snapshot for a relocation, the kind of
  // recovery otherwise); a restore is unknown and defaults to the primary. The user can switch.
  const guessPrimary = $derived(target.kind === 'planned' ? (target.move.primary ?? true) : (target.row.primary ?? true));
  let copy = $state<'primary' | 'replica'>('primary');
  let explain = $state.raw<ExplainResponse | null>(null);
  let explainError = $state.raw<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | undefined;

  // Another row: forget the explanation of the previous one.
  $effect(() => {
    void key;
    copy = guessPrimary ? 'primary' : 'replica';
    explain = null;
    explainError = null;
    loading = false;
    controller?.abort();
    controller = undefined;
    return () => controller?.abort();
  });

  async function runExplain() {
    controller?.abort();
    const ac = new AbortController();
    controller = ac;
    loading = true;
    explainError = null;
    try {
      const r = await api.get<ExplainResponse>(
        `${ctx.apiBase}/relocations/explain`,
        { index, shard, primary: copy === 'primary' },
        ac.signal,
      );
      if (!ac.signal.aborted) explain = r;
    } catch (e) {
      if (!ac.signal.aborted) {
        explain = null;
        explainError = e;
      }
    } finally {
      if (!ac.signal.aborted) loading = false;
    }
  }
</script>

<aside class="panel" aria-label="Move details" data-testid="reloc-panel">
  <header>
    <h2 title="{index} [{shard}]">
      <EntityLink cluster={ctx.id} kind="index" name={index} /> <span class="shardno">[{shard}]</span>
    </h2>
    <button type="button" class="close" aria-label="Close panel" onclick={onclose}>&times;</button>
  </header>

  <p class="move">
    {#if from}<span class="mono"><EntityLink cluster={ctx.id} kind="node" name={from} /></span>{:else}<span class="muted">{EM_DASH}</span>{/if}
    <span class="arrow" aria-label="to">&rarr;</span>
    {#if to}<span class="mono"><EntityLink cluster={ctx.id} kind="node" name={to} /></span>{:else}<span class="muted">{EM_DASH}</span>{/if}
  </p>

  {#if row}
    <dl>
      <dt>Why</dt>
      <dd title={REASON_HELP[row.reason] ?? ''}>{reasonLabel(row.reason)} <span class="muted">({row.recovery_type})</span></dd>
      <dt>Stage</dt>
      <dd>{row.stage || EM_DASH}</dd>
      <dt>Bytes</dt>
      <dd>
        <ProgressBar
          value={progressOf(row)}
          label="Bytes copied of {index} [{shard}]"
          detail="{formatBytes(row.bytes_recovered)} / {formatBytes(row.bytes_to_copy)}"
        />
      </dd>
      <dt>Files</dt>
      <dd>
        {formatProgress(row.files_percent)}
        <span class="muted">({formatInt(row.files_recovered)} / {formatInt(row.files_to_copy)})</span>
      </dd>
      <dt>Translog</dt>
      <dd>{formatProgress(row.translog_percent)}</dd>
      <dt>Elapsed</dt>
      <dd>{formatDuration(row.time_ms)}</dd>
    </dl>
    <p class="muted small">{REASON_HELP[row.reason] ?? ''}</p>
  {:else}
    <p class="muted small">
      Planned by the master (from the internal desired-balance API): this copy is on <b>{from ?? EM_DASH}</b> now and the
      desired allocation puts it on <b>{to ?? EM_DASH}</b>. Nothing is moving yet; Elasticsearch starts the move when its
      limits allow.
    </p>
    {#if target.kind === 'planned'}
      <p class="small" data-testid="panel-planned-size">
        Estimated size: <b>{target.move.bytes === null ? 'unknown' : formatBytes(target.move.bytes)}</b>
        <span class="muted">(the copy on {from ?? EM_DASH} in the last snapshot; a replica may reuse data already on the target)</span>
      </p>
    {/if}
  {/if}

  {#if target.kind === 'planned' && reason}
    <section class="why" aria-label="Why it has not started" data-testid="panel-planned-why">
      <h3>Why it has not started</h3>
      <AllocationDetail row={reason} clusterId={ctx.id} />
    </section>
  {/if}

  <section class="explain" aria-label="Allocation explain">
    <h3>Why is it there?</h3>
    <div class="controls">
      <label>
        <span class="muted">Copy</span>
        <select bind:value={copy} aria-label="Which copy to explain" data-testid="explain-copy">
          <option value="primary">primary</option>
          <option value="replica">replica</option>
        </select>
      </label>
      <button type="button" onclick={() => void runExplain()} disabled={loading} data-testid="explain-run">
        {loading ? 'Asking…' : 'Explain allocation'}
      </button>
    </div>
    <p class="muted small">Asks Elasticsearch (<code>_cluster/allocation/explain</code>) on demand; the answer is a digest.</p>

    {#if explainError}
      <ErrorView error={explainError} onretry={() => void runExplain()} compact />
    {/if}
    {#if explain}
      <div class="result" data-testid="explain-result">
        <p class="title">{explainTitle(explain)}</p>
        {#if explain.current_node}<p class="small">On <span class="mono">{explain.current_node}</span></p>{/if}
        {#if explain.unassigned_reason}
          <p class="small">Unassigned: <code>{explain.unassigned_reason}</code>{#if explain.last_allocation_status} (last status <code>{explain.last_allocation_status}</code>){/if}</p>
        {/if}
        {#each explain.facts as f (f.label)}
          <div class="fact">
            <p>
              <span class="q">{FACT_LABELS[f.label] ?? f.label}</span>
              {#if f.decision}<span class="chip {decisionClass(f.decision)}">{f.decision}</span>{/if}
            </p>
            {#if f.explanation}<p class="small">{f.explanation}</p>{/if}
            {#each blockingDeciders(f.deciders) as d (d.decider)}
              <p class="small decider"><code>{d.decider}</code> <span class="chip {decisionClass(d.decision)}">{d.decision}</span> {d.explanation}</p>
            {/each}
          </div>
        {/each}
        {#if explain.nodes.length > 0}
          <h4>Candidate nodes</h4>
          <div class="nodes">
            {#each explain.nodes as n (n.name)}
              <details>
                <summary>
                  <span class="mono">{n.name}</span>
                  <span class="chip {decisionClass(n.decision)}">{n.decision}</span>
                  {#if n.weight_ranking !== null}<span class="muted small">rank {n.weight_ranking}</span>{/if}
                </summary>
                {#each blockingDeciders(n.deciders) as d (d.decider)}
                  <p class="small decider"><code>{d.decider}</code> {d.explanation}</p>
                {:else}
                  <p class="small muted">No blocking decider.</p>
                {/each}
              </details>
            {/each}
          </div>
        {/if}
        {#if explain.truncated}<p class="small muted">The answer was cut to keep it short (50 nodes, 20 deciders each).</p>{/if}
      </div>
    {/if}
  </section>
</aside>

<style>
  .panel {
    width: 460px;
    max-width: 45vw;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 14px;
    background: var(--surface);
    border-left: 1px solid var(--border);
    overflow: auto;
  }
  header {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  h2 {
    flex: 1;
    min-width: 0;
    font-size: 15px;
    font-family: var(--mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    margin: 0;
  }
  h2 :global(a) {
    color: var(--text);
  }
  .shardno {
    color: var(--text-muted);
  }
  h3 {
    margin: 4px 0 0;
    font-size: 13px;
  }
  h4 {
    margin: 8px 0 2px;
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
  }
  .close {
    font-size: 18px;
    line-height: 1;
    padding: 0 8px;
  }
  p {
    margin: 0;
  }
  .move {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 8px;
    align-items: center;
  }
  .arrow {
    color: var(--g-relocating, var(--accent));
    font-weight: 700;
  }
  .mono,
  code {
    font-family: var(--mono);
    font-size: 12px;
  }
  dl {
    display: grid;
    grid-template-columns: 76px 1fr;
    gap: 4px 8px;
    margin: 0;
  }
  dt {
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    min-width: 0;
  }
  .muted {
    color: var(--text-muted);
  }
  .small {
    font-size: 12.5px;
  }
  .why {
    border-top: 1px solid var(--border);
    padding-top: 8px;
  }
  .why h3 {
    margin: 0 0 4px;
    font-size: 14px;
  }
  .explain {
    border-top: 1px solid var(--border);
    padding-top: 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .controls {
    display: flex;
    gap: 10px;
    align-items: center;
  }
  select {
    padding: 2px 6px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 4px;
  }
  .result {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .title {
    font-weight: 600;
  }
  .fact {
    padding: 6px 8px;
    border-left: 3px solid var(--border);
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .q {
    font-weight: 600;
    margin-right: 6px;
  }
  .decider {
    overflow-wrap: anywhere;
  }
  .chip {
    display: inline-block;
    padding: 0 6px;
    border-radius: 9px;
    font-size: 11.5px;
    font-weight: 600;
    border: 1px solid var(--border);
  }
  .chip.yes {
    border-color: var(--ok);
    color: var(--ok-text);
  }
  .chip.no {
    border-color: var(--error);
    color: var(--error);
  }
  .chip.wait {
    border-color: var(--warn);
    color: var(--warn-text);
  }
  .nodes details {
    border-bottom: 1px solid var(--row-border);
    padding: 3px 0;
  }
  .nodes summary {
    cursor: pointer;
    display: flex;
    gap: 8px;
    align-items: center;
  }
</style>
