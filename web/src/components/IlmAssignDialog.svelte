<script lang="ts">
  import Loading from './Loading.svelte';
  // Assign a policy to an index: the policy is picked from the policy list, a rollover alias is optional
  // (policies with a rollover action on an index that is not part of a data stream need one).
  import { untrack } from 'svelte';
  import { api } from '../lib/api';
  import type { IlmPolicyWindow } from '../api-types/IlmPolicyWindow';
  import { policyNameProblem } from '../lib/ilm';
  import { access } from '../lib/access.svelte';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';
  import IndexCombobox from './IndexCombobox.svelte';

  const TEXT = {
    title: (index: string) => `Assign a policy to ${index}`,
    review: 'Review request',
    policy: 'Policy',
    policyPlaceholder: 'Search the policies',
    alias: 'Rollover alias',
    aliasPlaceholder: 'optional',
    aliasHint: 'Only for a policy whose hot phase has a rollover action, on an index that is not part of a data stream: the alias that points to the index and is rolled over. It is stored in index.lifecycle.rollover_alias.',
    aliasHintLabel: 'About the rollover alias',
    note: 'The index starts at the beginning of the policy. An index that already has a policy switches to the new one.',
    unknown: 'This name is not in the policy list. Elasticsearch accepts it, and the index fails at its first step until the policy exists.',
    invalid: 'This is not a valid policy name.',
    loading: 'Loading the policies…',
    loadFailed: 'The policy list could not be loaded; you can still type a name.',
  };

  interface Props {
    apiBase: string;
    index: string;
    current: string | null;
    onreview: (policy: string, rolloverAlias: string) => void;
    oncancel: () => void;
  }

  let { apiBase, index, current, onreview, oncancel }: Props = $props();

  // Review leads to a write on this index: a known refusal turns it off.
  const gate = $derived(access.gate('ilm.index', index, 'dialog'));

  let policy = $state(untrack(() => current ?? ''));
  let alias = $state('');
  let names = $state.raw<string[] | null>(null);
  let failed = $state(false);

  $effect(() => {
    const controller = new AbortController();
    api
      .get<IlmPolicyWindow>(`${apiBase}/ilm/policies`, { limit: 500, sort: 'name' }, controller.signal)
      .then((w) => (names = w.rows.map((r) => r.name)))
      .catch(() => {
        if (!controller.signal.aborted) {
          failed = true;
          names = [];
        }
      });
    return () => controller.abort();
  });

  const typed = $derived(policy.trim());
  const invalid = $derived(typed !== '' && policyNameProblem(typed) !== null);
  const unknown = $derived(names !== null && typed !== '' && !invalid && !names.includes(typed));
</script>

<ConfirmDialog
  title={TEXT.title(index)}
  tone="warn"
  confirmLabel={TEXT.review}
  confirmDisabled={typed === '' || invalid || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  focus="none"
  onconfirm={() => onreview(typed, alias)}
  {oncancel}
>
  {#snippet reason()}<AccessReason action="ilm.index" scope={index} suffix="dialog" align="end" />{/snippet}
  <div class="form" data-testid="ilm-assign-dialog">
    <p class="note">{TEXT.note}</p>
    {#if names === null}
      <div class="muted"><Loading text={TEXT.loading} /></div>
    {:else}
      <IndexCombobox
        bind:value={policy}
        apiBase={apiBase}
        fixed={names}
        label={TEXT.policy}
        placeholder={TEXT.policyPlaceholder}
        testid="ilm-assign-policy"
        invalid={invalid}
      />
    {/if}
    {#if failed}<p class="muted" role="status">{TEXT.loadFailed}</p>{/if}
    {#if invalid}<p class="problem" role="alert" data-testid="ilm-assign-invalid">{TEXT.invalid}</p>{/if}
    {#if unknown}<p class="warn" data-testid="ilm-assign-unknown">{TEXT.unknown}</p>{/if}
    <label class="field">
      <span>{TEXT.alias}<Hint text={TEXT.aliasHint} label={TEXT.aliasHintLabel} /></span>
      <input bind:value={alias} placeholder={TEXT.aliasPlaceholder} autocomplete="off" spellcheck="false" data-testid="ilm-assign-alias" />
    </label>
  </div>
</ConfirmDialog>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .note,
  .muted {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 13px;
  }
  .field input {
    font-family: var(--mono);
  }
  .problem {
    margin: 0;
    color: var(--error);
    font-size: 13px;
  }
  .warn {
    margin: 0;
    color: var(--warn-text);
    font-size: 13px;
  }
</style>
