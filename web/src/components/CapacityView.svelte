<script lang="ts">
  // The Capacity planner: three estimates, "Move between tiers", "ILM what-if", and "Switch policy". Analysis only:
  // nothing is changed in the cluster. The forms are remembered per cluster while the page is open.
  import { untrack } from 'svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { recallState, rememberState, type CapacityState } from '../lib/capacity';
  import CapacityIlm from './CapacityIlm.svelte';
  import CapacitySwitch from './CapacitySwitch.svelte';
  import CapacityMove from './CapacityMove.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    sections: 'Capacity planner sections',
    move: 'Move between tiers',
    ilm: 'ILM what-if',
    switch: 'Switch policy',
    note: 'Analysis only: nothing is changed in the cluster. The numbers are estimates.',
    hintLabel: 'About the estimates',
    hint:
      'Sizes come from the current index statistics and include replicas. Each shard copy is assumed to move once, to a node of the target tier, and two copies of a shard never share a node. Disk figures are the totals and used space of the nodes that carry the tier role, and the watermarks are the ones configured in the cluster (the Elasticsearch defaults when they cannot be read; the result says which). Durations are an order of magnitude, not a promise.',
  };

  let { ctx }: { ctx: ClusterContext } = $props();

  const st = $state<CapacityState>(untrack(() => recallState(ctx.id)));
  untrack(() => rememberState(ctx.id, st));
</script>

<div class="page" data-testid="cap-view-root">
  <div class="intro">
    <p class="note" data-testid="cap-note">{TEXT.note}</p>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
  </div>

  <div class="sub" role="tablist" aria-label={TEXT.sections}>
    <button
      type="button"
      role="tab"
      id="cap-tab-move"
      aria-selected={st.sub === 'move'}
      aria-controls="cap-panel-move"
      class:active={st.sub === 'move'}
      data-testid="cap-sub-move"
      onclick={() => (st.sub = 'move')}>{TEXT.move}</button
    >
    <button
      type="button"
      role="tab"
      id="cap-tab-ilm"
      aria-selected={st.sub === 'ilm'}
      aria-controls="cap-panel-ilm"
      class:active={st.sub === 'ilm'}
      data-testid="cap-sub-ilm"
      onclick={() => (st.sub = 'ilm')}>{TEXT.ilm}</button
    >
    <button
      type="button"
      role="tab"
      id="cap-tab-switch"
      aria-selected={st.sub === 'switch'}
      aria-controls="cap-panel-switch"
      class:active={st.sub === 'switch'}
      data-testid="cap-sub-switch"
      onclick={() => (st.sub = 'switch')}>{TEXT.switch}</button
    >
  </div>

  {#if st.sub === 'move'}
    <div role="tabpanel" id="cap-panel-move" aria-labelledby="cap-tab-move" class="panel">
      <CapacityMove {ctx} form={st.move} />
    </div>
  {:else if st.sub === 'switch'}
    <div role="tabpanel" id="cap-panel-switch" aria-labelledby="cap-tab-switch" class="panel">
      <CapacitySwitch {ctx} form={st.switch} />
    </div>
  {:else}
    <div role="tabpanel" id="cap-panel-ilm" aria-labelledby="cap-tab-ilm" class="panel">
      <CapacityIlm {ctx} form={st.ilm} />
    </div>
  {/if}
</div>

<style>
  .page {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding-bottom: 24px;
  }
  .intro {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 10px 16px 4px;
  }
  .note {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .sub {
    display: flex;
    gap: 4px;
    padding: 6px 16px 0;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .sub button {
    padding: 5px 14px;
    border: 1px solid transparent;
    border-bottom: none;
    border-radius: 6px 6px 0 0;
    background: none;
    font: inherit;
    color: var(--text-muted);
    cursor: pointer;
    margin-bottom: -1px;
  }
  .sub button.active {
    color: var(--text);
    background: var(--bg);
    border-color: var(--border);
    font-weight: 600;
  }
  .panel {
    padding: 12px 16px;
  }
</style>
