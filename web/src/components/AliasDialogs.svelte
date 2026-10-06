<script lang="ts" module>
  import type { AliasAction } from '../api-types/AliasAction';
  import type { AliasForm } from '../lib/aliases';

  /** Which dialog is open. Every write ends in `review`. */
  export type AliasDialog =
    | { kind: 'edit'; mode: 'add' | 'edit'; initial: AliasForm }
    | { kind: 'move'; alias?: string; from?: string }
    | { kind: 'actions'; initial?: string }
    | { kind: 'filter'; alias: string; index: string }
    | { kind: 'review'; actions: AliasAction[] };
</script>

<script lang="ts">
  // Shows the open alias dialog (add or edit, move, hand-written actions, a filter, or the review
  // step) for the Aliases screen and the alias section of the index detail.
  import AliasActionsDialog from './AliasActionsDialog.svelte';
  import AliasEditDialog from './AliasEditDialog.svelte';
  import AliasFilterDialog from './AliasFilterDialog.svelte';
  import AliasMoveDialog from './AliasMoveDialog.svelte';
  import AliasReview from './AliasReview.svelte';

  interface Props {
    apiBase: string;
    dialog: AliasDialog | null;
    /** Called after Elasticsearch acknowledged a write. */
    onsent: () => void;
  }

  let { apiBase, dialog = $bindable(null), onsent }: Props = $props();

  const review = (actions: AliasAction[]) => (dialog = { kind: 'review', actions });
  const close = () => (dialog = null);
</script>

{#if dialog?.kind === 'edit'}
  <AliasEditDialog {apiBase} mode={dialog.mode} initial={dialog.initial} onreview={review} oncancel={close} />
{:else if dialog?.kind === 'move'}
  <AliasMoveDialog {apiBase} alias={dialog.alias} from={dialog.from} onreview={review} oncancel={close} />
{:else if dialog?.kind === 'actions'}
  <AliasActionsDialog initial={dialog.initial} onreview={review} oncancel={close} />
{:else if dialog?.kind === 'filter'}
  <AliasFilterDialog {apiBase} alias={dialog.alias} index={dialog.index} onclose={close} />
{:else if dialog?.kind === 'review'}
  <AliasReview
    {apiBase}
    actions={dialog.actions}
    onsent={() => {
      dialog = null;
      onsent();
    }}
    oncancel={close}
  />
{/if}
