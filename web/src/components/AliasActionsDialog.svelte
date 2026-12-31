<script lang="ts">
  // The general case: a hand-written list of actions as JSON (several aliases, wildcards in
  // removals, a swap of several aliases at once). Validated while typing; Review hands the list
  // to the same review step as every other write.
  import { untrack } from 'svelte';
  import type { AliasAction } from '../api-types/AliasAction';
  import { aliasScopes } from '../lib/access';
  import { ACTIONS_TEMPLATE, checkActionsText, MAX_ACTIONS } from '../lib/aliases';
  import { checkIndicesSoon, gateAny } from '../lib/indexCheck';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';
  import { fixedBodyComplete } from '../lib/consolecomplete';

  const aliasComplete = fixedBodyComplete('POST', '/_aliases');

  const TEXT = {
    title: 'Edit the actions',
    review: 'Review…',
    intro: (max: number) =>
      `Write the body of POST /_aliases yourself: up to ${max} actions, each {"add": {...}} or {"remove": {...}}. They are applied together, in order, or not at all. Nothing is sent until you have reviewed the request.`,
    hint:
      'An add needs index (or indices) and alias (or aliases) and may carry filter, routing, index_routing, search_routing, is_write_index, is_hidden and must_exist. A remove needs index and alias, and both may contain * . Deleting indices (remove_index) is not offered.',
    hintLabel: 'About the actions',
    helpLine: 'What can an action contain?',
    label: 'The actions as JSON',
    problems: {
      empty: 'Write the actions first',
      json: 'The text is not valid JSON (see the editor)',
      shape: 'The body must be {"actions": [ ... ]}',
      no_actions: 'There must be at least one action',
      too_many: (max: number) => `At most ${max} actions in one request`,
      one_key: (n: number) => `Action ${n} must have exactly one key, "add" or "remove"`,
      remove_index: (n: number) => `Action ${n}: remove_index deletes indices and is not offered here`,
      unknown_action: (n: number) => `Action ${n}: use "add" or "remove"`,
      bad_name: (n: number) =>
        `Action ${n}: it needs an index and an alias with valid names (an alias being added is lowercase and has no wildcard)`,
    },
  };

  interface Props {
    initial?: string;
    onreview: (actions: AliasAction[]) => void;
    oncancel: () => void;
  }

  let { initial = ACTIONS_TEMPLATE, onreview, oncancel }: Props = $props();

  let text = $state(untrack(() => initial));
  let jsonValid = $state(true);
  const check = $derived(checkActionsText(text));
  // The indices the actions name: a known refusal for any of them stops the request before the review.
  const touched = $derived(check.ok ? aliasScopes({ actions: check.actions }) : []);
  const gate = $derived(gateAny('aliases.write', touched, 'dialog'));
  $effect(() => checkIndicesSoon(touched));
  const message = $derived.by(() => {
    if (check.ok || !jsonValid) return '';
    const n = check.n ?? 0;
    switch (check.code) {
      case 'too_many':
        return TEXT.problems.too_many(MAX_ACTIONS);
      case 'one_key':
        return TEXT.problems.one_key(n);
      case 'remove_index':
        return TEXT.problems.remove_index(n);
      case 'unknown_action':
        return TEXT.problems.unknown_action(n);
      case 'bad_name':
        return TEXT.problems.bad_name(n);
      case 'empty':
        return TEXT.problems.empty;
      case 'json':
        return TEXT.problems.json;
      case 'no_actions':
        return TEXT.problems.no_actions;
      default:
        return TEXT.problems.shape;
    }
  });
</script>

<ConfirmDialog
  title={TEXT.title}
  confirmLabel={TEXT.review}
  confirmDisabled={!check.ok || !jsonValid || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  focus="none"
  onconfirm={() => check.ok && onreview(check.actions)}
  {oncancel}
>
  {#snippet reason()}{#if gate.disabled}<AccessReason action="aliases.write" scope={gate.scope} suffix="dialog" align="end" />{/if}{/snippet}
  <p class="intro">{TEXT.intro(MAX_ACTIONS)}</p>
  <JsonEditor bind:value={text} bind:valid={jsonValid} ariaLabel={TEXT.label} height="14rem" testid="alias-actions" complete={aliasComplete} />
  <p class="err" role="alert" data-testid="alias-actions-problem">{message}</p>
  <p class="help">{TEXT.helpLine}<Hint text={TEXT.hint} label={TEXT.hintLabel} /></p>
</ConfirmDialog>

<style>
  .intro {
    margin: 0;
    color: var(--text-muted);
  }
  .help {
    margin: 0;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .err {
    margin: 0;
    color: var(--error);
    font-size: 12.5px;
  }
  .err:empty {
    display: none;
  }
</style>
