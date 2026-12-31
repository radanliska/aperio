<script lang="ts">
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { fill } from '../lib/access';
  import { checkIndicesSoon } from '../lib/indexCheck';
  import { OPS } from '../lib/ops';
  import type { IndexAction } from '../api-types/IndexAction';
  import type { SelectionStore } from '../lib/selection.svelte';
  import { access } from '../lib/access.svelte';
  import { checkableNames, firstWhenAllDenied, opActionId } from '../lib/accessSelection';
  import AccessReason from './AccessReason.svelte';
  import type { IlmBulkTarget } from '../api-types/IlmBulkTarget';
  import IlmBulkDialog from './IlmBulkDialog.svelte';
  import OpFlow from './OpFlow.svelte';

  const TEXT = {
    selectFirst: 'Select indices first',
    /** `{label}` is the verb of the button ("Close"). */
    onSelected: '{label} the selected indices',
    ilm: 'ILM policy…',
    ilmTitle: 'Assign, change, or remove the ILM policy of the selected indices, after a preview of the impact',
  };

  let { ctx, sel }: { ctx: ClusterContext; sel: SelectionStore } = $props();

  let flow = $state<OpFlow>();
  let phase = $state<'idle' | 'confirm' | 'running' | 'done' | 'error'>('idle');

  const count = $derived(sel.size);
  const disabled = $derived(count === 0 || phase !== 'idle');

  // Verdicts of an explicit selection of at most 50 names come from the server; a filter selection
  // only knows what an earlier refusal taught.
  $effect(() => checkIndicesSoon(checkableNames(sel.value)));

  /** The gate of one operation: off only when the selection is known to be refused entirely. */
  function gateOf(action: IndexAction) {
    const id = opActionId(action);
    const value = sel.value;
    if (value.mode === 'filter') {
      const g = access.gate(id, undefined, action);
      return { ...g, show: g.disabled, scope: undefined };
    }
    const first = firstWhenAllDenied(checkableNames(value), (n) => access.can(id, n).allowed === false);
    if (first === undefined) return { disabled: false, reason: undefined, describedby: undefined, show: false, scope: undefined };
    const g = access.gate(id, first, action);
    return { ...g, show: true, scope: first };
  }

  let ilmTarget = $state.raw<IlmBulkTarget | null>(null);

  function startIlm() {
    const v = sel.value;
    if (sel.size === 0) return;
    ilmTarget = v.mode === 'names' ? { names: [...v.names] } : { filter: { ...v.filter } };
  }

  function start(a: IndexAction) {
    if (sel.size === 0) return;
    flow?.start(a, sel.value);
  }
</script>

<div class="ops" role="toolbar" aria-label="Index operations" data-testid="ops-bar">
  {#each OPS as o (o.action)}
    {@const g = gateOf(o.action)}
    <span class="opgroup">
      <button
        type="button"
        class="op"
        class:danger={o.action === 'delete'}
        disabled={disabled || g.disabled}
        aria-describedby={g.describedby}
        title={g.reason ?? (count === 0 ? TEXT.selectFirst : fill(TEXT.onSelected, { label: o.label }))}
        data-action={o.action}
        onclick={() => start(o.action)}
      >
        {o.label}
      </button>
      {#if g.show}<AccessReason action={opActionId(o.action)} scope={g.scope} suffix={o.action} />{/if}
    </span>
  {/each}
  <button type="button" class="op" disabled={disabled} title={count === 0 ? TEXT.selectFirst : TEXT.ilmTitle} onclick={startIlm} data-action="ilm_policy" data-testid="ops-ilm">{TEXT.ilm}</button>
</div>

{#if ilmTarget}
  <IlmBulkDialog {ctx} target={ilmTarget} count={sel.size} onclose={() => (ilmTarget = null)} ondone={() => { sel.clear(); void ctx.refreshNow(); }} />
{/if}

<OpFlow bind:this={flow} {ctx} {sel} bind:phase />

<style>
  .ops {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 4px;
    align-items: center;
  }
  .opgroup {
    display: inline-flex;
    align-items: center;
  }
  .op {
    padding: 2px 10px;
  }
  .op.danger:not(:disabled) {
    border-color: var(--error);
    color: var(--error);
  }
</style>
