<script lang="ts">
  // The expanded part of an Allocation row: the verdict, every finding with its fix and the setting link,
  // and what Elasticsearch said per node (nodes with the same verdict are one group).
  import type { AllocationRow } from '../api-types/AllocationRow';
  import {
    UNCERTAINTY_HELP,
    UNCERTAINTY_LABEL,
    VERDICT_HELP,
    VERDICT_LABEL,
    findingDetail,
    findingFix,
    findingShort,
    nodeCountText,
    settingLink,
    verdictOf,
  } from '../lib/allocadvice';
  import { formatInt } from '../lib/format';
  import Uncertainty from './AllocationUncertainty.svelte';

  const TEXT = {
    verdict: 'Verdict',
    causes: 'What stops it',
    fix: 'What to do',
    setting: 'Setting',
    change: 'Change it',
    noCauses: 'Nothing to fix: Elasticsearch found no rule in the way.',
    nodes: 'Verdict per node',
    group: '{n} {nodes}',
    more: 'and {n} more',
    cut: 'The list of groups is cut; the node groups with the fewest nodes are not shown.',
    snapshotReason: 'Reason it became unassigned (from the shard list)',
    details: 'Details from Elasticsearch',
    lastStatus: 'Last allocation status',
    raw: 'Elasticsearch said',
    notExplained: 'This shard could not be explained',
    desired: 'The master wants it on {node}; it has not moved yet.',
  };

  let { row, clusterId }: { row: AllocationRow; clusterId: string } = $props();

  const verdict = $derived(verdictOf(row.advice));
  const findings = $derived(row.advice?.findings ?? []);
</script>

<div class="detail" data-testid="alloc-detail">
  {#if row.explain_error}
    <p class="warn" role="status"><strong>{TEXT.notExplained}:</strong> {row.explain_error}</p>
  {/if}

  {#if row.advice}
    <p class="verdict" data-testid="alloc-verdict" data-verdict={verdict}>
      <strong>{TEXT.verdict}:</strong>
      {VERDICT_LABEL[verdict]}. <span class="muted">{VERDICT_HELP[verdict]}</span>
    </p>
  {/if}
  {#if row.kind === 'undesired' && row.desired}
    <p class="muted">{TEXT.desired.replace('{node}', row.desired)}</p>
  {/if}

  {#if row.explained && findings.length === 0 && row.advice}
    <p class="muted">{TEXT.noCauses}</p>
  {/if}

  {#each findings as f, i (i)}
    {@const link = settingLink(clusterId, f, row.index)}
    {@const count = nodeCountText(f)}
    <section class="finding" data-testid="alloc-finding" data-code={f.code}>
      <h4>
        <Uncertainty level={f.uncertainty} />
        <span>{findingShort(f)}</span>
        {#if count}<span class="muted count">({count})</span>{/if}
      </h4>
      <p>{findingDetail(f)}</p>
      <p class="fix"><strong>{TEXT.fix}:</strong> {findingFix(f)}</p>
      {#if f.setting}
        <p class="setting">
          <strong>{TEXT.setting}:</strong>
          <code>{f.setting}</code>{#if f.setting_value} = <code>{f.setting_value}</code>{/if}
          {#if link}
            <a href={link} data-testid="alloc-setting-link">{TEXT.change}</a>
          {/if}
        </p>
      {/if}
      {#if f.raw}
        <p class="rawtext"><strong>{TEXT.raw}:</strong> <span class="mono">{f.raw}</span></p>
      {/if}
      <p class="muted sure">{UNCERTAINTY_LABEL[f.uncertainty]}: {UNCERTAINTY_HELP[f.uncertainty]}</p>
    </section>
  {/each}

  {#if row.unassigned_reason}
    <p class="muted"><strong>{TEXT.snapshotReason}:</strong> <span class="mono">{row.unassigned_reason}</span></p>
  {/if}
  {#if row.unassigned_details}
    <p class="muted"><strong>{TEXT.details}:</strong> {row.unassigned_details}</p>
  {/if}
  {#if row.last_allocation_status}
    <p class="muted"><strong>{TEXT.lastStatus}:</strong> <span class="mono">{row.last_allocation_status}</span></p>
  {/if}

  {#if row.node_groups.length > 0}
    <h4 class="nodes-h">{TEXT.nodes} <span class="muted">({formatInt(row.nodes_total)})</span></h4>
    <ul class="groups" data-testid="alloc-groups">
      {#each row.node_groups as g, gi (gi)}
        <li>
          <span class="dec {g.decision}">{g.decision}</span>
          <span class="muted">{TEXT.group.replace('{n}', formatInt(g.node_count)).replace('{nodes}', g.node_count === 1 ? 'node' : 'nodes')}:</span>
          <span class="mono">{g.names.join(', ')}{#if g.node_count > g.names.length}, {TEXT.more.replace('{n}', formatInt(g.node_count - g.names.length))}{/if}</span>
          {#if g.deciders.length > 0}
            <ul class="deciders">
              {#each g.deciders as d, di (di)}
                <li><span class="mono">{d.decider}</span> <span class="dec {d.decision}">{d.decision}</span> {d.explanation}</li>
              {/each}
            </ul>
          {/if}
        </li>
      {/each}
    </ul>
    {#if row.groups_truncated}<p class="muted">{TEXT.cut}</p>{/if}
  {/if}
</div>

<style>
  .detail {
    padding: 8px 12px 12px;
    background: var(--surface);
    border-left: 4px solid var(--border);
    overflow-wrap: anywhere;
    font-size: 13px;
  }
  p {
    margin: 4px 0;
  }
  h4 {
    margin: 0 0 4px;
    font-size: 13px;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .nodes-h {
    margin-top: 12px;
  }
  .finding {
    margin: 8px 0;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .muted {
    color: var(--text-muted);
  }
  .count {
    font-weight: 400;
  }
  .sure {
    font-size: 12px;
  }
  .warn {
    color: var(--warn-text);
  }
  .mono,
  code {
    font-family: var(--mono, monospace);
  }
  .groups,
  .deciders {
    margin: 4px 0;
    padding-left: 18px;
  }
  .groups > li {
    margin: 6px 0;
  }
  .dec {
    font-size: 12px;
    font-weight: 600;
  }
  .dec.no {
    color: var(--error);
  }
  .dec.throttled,
  .dec.worse_balance,
  .dec.not_preferred {
    color: var(--warn-text);
  }
  .dec.yes {
    color: var(--ok-text);
  }
  a {
    margin-left: 6px;
  }
</style>
