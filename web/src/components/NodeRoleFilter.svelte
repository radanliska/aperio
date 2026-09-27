<script lang="ts">
  import type { Snippet } from 'svelte';
  import { onDestroy } from 'svelte';
  import { resetRoleSelection, type RoleSelection } from '../lib/nodeRoleFilter';
  import { NODE_ROLES, toggleRole } from '../lib/windows';
  import Hint from './Hint.svelte';

  /**
   * The node-type buttons with the AND / OR switch, used by the Nodes tab, the density map, and the
   * shard matrix. `selection` is the view's own state (it is edited in place). The selection is
   * not carried between views: it is cleared when this component goes away, so a view that is
   * entered again starts without a node-type filter. Only the roles and the switch are reset, never
   * the other filters of the view. `children` renders after the switch (a reset link, a toggle).
   */
  let {
    selection,
    hint,
    children,
  }: {
    selection: RoleSelection;
    /** Text of the "?" hint. */
    hint: string;
    children?: Snippet;
  } = $props();

  onDestroy(() => resetRoleSelection(selection));
</script>

<div class="roles" data-testid="role-filter">
  <div class="chips" role="group" aria-label="Role filter">
    {#each NODE_ROLES as r (r)}
      <button
        type="button"
        class="chip"
        aria-pressed={selection.role.includes(r)}
        data-role={r}
        onclick={() => (selection.role = toggleRole(selection.role, r))}>{r}</button
      >
    {/each}
  </div>
  <span class="muted">Match</span>
  <div class="chips mode" role="group" aria-label="Match mode for several roles">
    <button
      type="button"
      class="chip"
      aria-pressed={selection.roleMode === 'or'}
      title="Nodes that have any of the selected roles"
      data-mode="or"
      onclick={() => (selection.roleMode = 'or')}>OR</button
    >
    <button
      type="button"
      class="chip"
      aria-pressed={selection.roleMode === 'and'}
      title="Nodes that have all of the selected roles"
      data-mode="and"
      onclick={() => (selection.roleMode = 'and')}>AND</button
    >
  </div>
  <Hint text={hint} label="About the node type filter" />
  {@render children?.()}
</div>

<style>
  .roles {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12px;
  }
  .chips {
    display: inline-flex;
    gap: 4px;
    flex-wrap: wrap;
  }
  .chip {
    padding: 2px 10px;
    border-radius: 12px;
  }
  .chip[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
</style>
