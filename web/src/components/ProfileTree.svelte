<script lang="ts">
  import type { ProfileNode } from '../api-types/ProfileNode';
  import { allBranchKeys, breakdownText, flattenTree, formatNs, sharePercent } from '../lib/searchanalysis';
  import { TableSort } from '../lib/tablesort.svelte';
  import SortTh from './SortTh.svelte';

  let { nodes, total, id, label }: { nodes: readonly ProfileNode[]; total: number; id: string; label: string } = $props();

  const TEXT = {
    cols: { node: 'Node', time: 'Time', share: 'Share', breakdown: 'Largest parts' },
    expand: 'Expand',
    collapse: 'Collapse',
    expandAll: 'Expand all',
    collapseAll: 'Collapse all',
  };

  // Open by default: the trees are trimmed on the server, so they are small.
  let expanded = $state<ReadonlySet<string>>(new Set());
  let initialized = false;
  $effect.pre(() => {
    if (initialized) return;
    initialized = true;
    expanded = new Set(allBranchKeys(nodes, id));
  });

  // A click on a header orders the children of every node by that column; the tree itself stays as it is.
  const ts = new TableSort({ sort: '', dir: 'asc' });
  const nodeValue = (n: ProfileNode, k: string): string | number | null =>
    k === 'node' ? n.type : k === 'time' || k === 'share' ? n.time_ns : breakdownText(n);
  const rows = $derived(
    flattenTree(nodes, expanded, id, (siblings) =>
      ts.apply(
        siblings.map((_, i) => i),
        (i, k) => nodeValue(siblings[i]!, k),
      ),
    ),
  );

  function toggle(key: string): void {
    const full = id + key;
    const next = new Set(expanded);
    if (next.has(full)) next.delete(full);
    else next.add(full);
    expanded = next;
  }
  function setAll(open: boolean): void {
    expanded = open ? new Set(allBranchKeys(nodes, id)) : new Set();
  }
  const hasBranches = $derived(allBranchKeys(nodes, id).length > 0);
</script>

<div class="tree" data-testid="profile-tree">
  {#if hasBranches}
    <div class="acts">
      <button type="button" class="mini" onclick={() => setAll(true)}>{TEXT.expandAll}</button>
      <button type="button" class="mini" onclick={() => setAll(false)}>{TEXT.collapseAll}</button>
    </div>
  {/if}
  <div class="scroll">
    <table data-resize-exempt="dialog, drawer, popup or nested table" aria-label={label}>
      <thead>
        <tr>
          <SortTh label={TEXT.cols.node} {...ts.col('node')} />
          <SortTh label={TEXT.cols.time} {...ts.col('time', 'number')} />
          <SortTh label={TEXT.cols.share} {...ts.col('share', 'number')} />
          <SortTh label={TEXT.cols.breakdown} {...ts.col('breakdown')} />
        </tr>
      </thead>
      <tbody>
        {#each rows as r (r.key)}
          <tr data-testid="profile-node">
            <td class="wrap" style:padding-left="{12 + r.depth * 16}px">
              {#if r.hasChildren}
                <button type="button" class="linkbtn" aria-expanded={r.expanded} aria-label="{r.expanded ? TEXT.collapse : TEXT.expand} {r.node.type}" onclick={() => toggle(r.key)}>{r.expanded ? '▾' : '▸'}</button>
              {:else}
                <span class="gap" aria-hidden="true"></span>
              {/if}
              <strong>{r.node.type}</strong>
              {#if r.node.description}<span class="mono desc">{r.node.description}</span>{/if}
            </td>
            <td class="num">{formatNs(r.node.time_ns)}</td>
            <td class="num">{sharePercent(r.node.time_ns, total)}</td>
            <td class="wrap small">{breakdownText(r.node)}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
</div>

<style>
  .acts {
    display: flex;
    gap: 6px;
    padding: 4px 12px;
  }
  .mini {
    padding: 0 8px;
    font-size: 12px;
    line-height: 20px;
  }
  .gap {
    display: inline-block;
    width: 1em;
  }
  .desc {
    margin-left: 6px;
    color: var(--text-muted);
  }
  .small {
    font-size: 12px;
    color: var(--text-muted);
  }
</style>
