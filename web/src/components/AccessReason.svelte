<script lang="ts">
  // The reason a control is disabled, next to it. Renders nothing while the action is allowed or
  // unknown. A disabled button cannot take focus, so the reason is (1) text for screen readers that
  // the button points at with aria-describedby (use `access.gate(...).describedby`), and (2) a
  // focusable "?" (Hint) that shows the same sentence to keyboard and mouse users.
  //   {@const g = access.gate('settings.write')}
  //   <button disabled={g.disabled} aria-describedby={g.describedby}>Save</button>
  //   <AccessReason action="settings.write" />
  import { access } from '../lib/access.svelte';
  import { reasonId, type ActionId } from '../lib/access';
  import Hint from './Hint.svelte';

  const TEXT = {
    hintLabel: 'Why is this disabled?',
  };

  let {
    action,
    scope,
    suffix,
    align = 'start',
  }: {
    action: ActionId;
    /** The index name, for an index-scoped action. */
    scope?: string;
    /** Makes the id unique when the same action is explained twice on a screen. */
    suffix?: string;
    align?: 'start' | 'end';
  } = $props();

  const verdict = $derived(access.can(action, scope));
  const id = $derived(reasonId(action, scope, suffix));
</script>

{#if verdict.allowed === false && verdict.reason}
  <span class="reason">
    <span {id} class="sr-only" data-testid="access-reason" data-action={action}>{verdict.reason}</span>
    <Hint text={verdict.reason} label={TEXT.hintLabel} {align} />
  </span>
{/if}

<style>
  .reason {
    display: inline-flex;
    align-items: center;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    margin: -1px;
    padding: 0;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
    border: 0;
  }
</style>
