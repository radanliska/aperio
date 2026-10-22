<script lang="ts">
  import { untrack } from 'svelte';
  import type { AllocationState } from '../api-types/AllocationState';
  import { ApiError } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { ALLOCATION_MODES, getAllocation, setAllocation, type AllocationMode } from '../lib/shards';
  import { access } from '../lib/access.svelte';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';

  const TEXT = {
    badgeTitle: 'cluster.routing.allocation.enable: which shards Elasticsearch may allocate',
  };

  let { ctx }: { ctx: ClusterContext } = $props();

  let alloc = $state.raw<AllocationState | null>(null);
  let loadError = $state<string | null>(null);
  let menuOpen = $state(false);
  let pending = $state.raw<AllocationMode | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let menuEl = $state<HTMLDivElement>();
  let btn = $state<HTMLButtonElement>();

  async function load() {
    try {
      alloc = await getAllocation(ctx.apiBase);
      loadError = null;
    } catch (e) {
      loadError = e instanceof ApiError && e.kind === 'forbidden' ? 'no permission to read' : 'unavailable';
    }
  }

  $effect(() => {
    untrack(() => void load());
    // The setting lives in cluster settings, not in the snapshot, but a snapshot change is a good moment to look again.
    return ctx.onInvalidate((changed) => {
      if (changed.includes('summary')) void load();
    });
  });

  const effective = $derived(alloc?.effective ?? null);
  const restricted = $derived(effective !== null && effective !== 'all');
  const transientWins = $derived(alloc !== null && alloc.transient !== null);

  function choose(m: AllocationMode) {
    menuOpen = false;
    error = null;
    pending = m;
    // choosing what is already set (persistently) needs no request
  }

  async function apply() {
    if (!pending) return;
    busy = true;
    error = null;
    try {
      alloc = await setAllocation(ctx.apiBase, { enable: pending.value });
      pending = null;
      void ctx.refreshNow();
    } catch (e) {
      error = e instanceof ApiError ? (e.es?.privilege ? `${e.message} (missing privilege: ${e.es.privilege})` : e.message) : 'The change failed.';
    } finally {
      busy = false;
    }
  }

  function onDocClick(e: MouseEvent) {
    if (menuOpen && menuEl && !menuEl.contains(e.target as Node)) menuOpen = false;
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape' && menuOpen) {
      menuOpen = false;
      btn?.focus();
    }
  }
  /** The badge only opens the menu of changes: it is off for a known refusal (its text stays readable). */
  const gate = $derived(access.gate('allocation.write'));
  const dialogGate = $derived(access.gate('allocation.write', undefined, 'dialog'));

  const currentLabel = $derived(alloc === null ? (loadError ?? '…') : alloc.effective);
  const pendingTone = $derived(pending?.restrictive ? 'warn' : 'normal');
</script>

<svelte:document onclick={onDocClick} onkeydown={onKey} />

<div class="alloc" bind:this={menuEl}>
  <button
    bind:this={btn}
    type="button"
    class="badge-btn"
    class:restricted
    aria-haspopup="menu"
    aria-expanded={menuOpen}
    disabled={gate.disabled}
    aria-describedby={gate.describedby}
    title={gate.reason ?? TEXT.badgeTitle}
    onclick={() => (menuOpen = !menuOpen)}
    data-testid="allocation-badge"
  >
    <span class="k">Allocation</span>
    <span class="v">{currentLabel}</span>
    {#if restricted}<span class="warn" aria-hidden="true">&#9888;</span>{/if}
    <span aria-hidden="true">&#9662;</span>
  </button>
  <AccessReason action="allocation.write" align="end" />
  {#if menuOpen}
    <div class="menu" role="menu" aria-label="Shard allocation">
      {#each ALLOCATION_MODES as m (m.label)}
        <button type="button" role="menuitem" onclick={() => choose(m)} class:current={m.value === (alloc?.persistent ?? null) && m.value !== null}>
          {m.label}
          {#if m.value === alloc?.persistent && m.value !== null}<span class="muted">(set)</span>{/if}
        </button>
      {/each}
    </div>
  {/if}
</div>

{#if pending}
  <ConfirmDialog
    title={pending.value === null ? 'Reset shard allocation to the default?' : `Set shard allocation to "${pending.label}"?`}
    tone={pendingTone}
    confirmLabel={pending.value === null ? 'Reset to default' : `Set to ${pending.label}`}
    {busy}
    {error}
    confirmDisabled={dialogGate.disabled}
    confirmDescribedby={dialogGate.describedby}
    confirmTitle={dialogGate.reason}
    onconfirm={() => void apply()}
    oncancel={() => (pending = null)}
  >
    {#snippet reason()}<AccessReason action="allocation.write" suffix="dialog" align="end" />{/snippet}
    <p class="lead">
      This changes the persistent cluster setting <code>cluster.routing.allocation.enable</code> for the whole cluster.
      It is currently <strong>{alloc?.effective ?? 'unknown'}</strong>.
    </p>
    <p class="effect" class:restrictive={pending.restrictive}>{pending.effect}</p>
    {#if transientWins}
      <p class="note">
        A transient value (<code>{alloc?.transient}</code>) is also set and keeps winning over the persistent one. The
        transient setting is deprecated and cannot be changed here.
      </p>
    {/if}
    {#if pending.restrictive}
      <p class="note">Remember to set it back to <strong>all</strong> when you are done.</p>
    {/if}
  </ConfirmDialog>
{/if}

<style>
  .alloc {
    position: relative;
    display: inline-flex;
    align-items: center;
  }
  .badge-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 10px;
    border-radius: 12px;
  }
  .badge-btn .k {
    color: var(--text-muted);
    font-size: 12px;
  }
  .badge-btn .v {
    font-weight: 600;
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .badge-btn.restricted {
    border-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 22%, var(--surface));
    box-shadow: inset 0 0 0 1px var(--warn);
  }
  .warn {
    color: var(--warn-text);
  }
  .menu {
    position: absolute;
    z-index: 30;
    top: calc(100% + 4px);
    right: 0;
    min-width: 180px;
    display: flex;
    flex-direction: column;
    padding: 4px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
  }
  .menu button {
    text-align: left;
    border: none;
    padding: 6px 10px;
    font-family: var(--mono);
    font-size: 12.5px;
    border-radius: 4px;
  }
  .menu button:hover {
    background: var(--row-hover);
  }
  .muted {
    color: var(--text-muted);
    font-family: var(--font);
  }
  .lead,
  .effect,
  .note {
    margin: 0;
  }
  .effect {
    padding: 8px 10px;
    border-left: 3px solid var(--border);
    background: var(--surface-2);
  }
  .effect.restrictive {
    border-left-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  .note {
    font-size: 13px;
    color: var(--text-muted);
  }
  code {
    font-family: var(--mono);
    font-size: 12.5px;
  }
</style>
