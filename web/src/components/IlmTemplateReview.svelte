<script lang="ts">
  // Points the index template of a data stream at another ILM policy, so the backing indices the
  // stream creates later get it too. The edit is the ordinary template write: the exact diff is
  // shown, the streams that share the template are listed, and the PUT goes through the same route
  // and privilege as every other template write.
  import type { IlmTemplatePlan } from '../api-types/IlmTemplatePlan';
  import { access } from '../lib/access.svelte';
  import { ApiError, api } from '../lib/api';
  import { diffJson } from '../lib/jsonDiff';
  import { templatePath, type TemplateKind } from '../lib/templates';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import DocDiff from './DocDiff.svelte';

  const TEXT = {
    title: (name: string) => `Change the template ${name}?`,
    intro: (policy: string) => `New backing indices of the data streams below get the policy ${policy}. Existing backing indices are not changed by this step.`,
    adds: (name: string) => `No template sets a policy now, so the setting index.lifecycle.name is added to ${name}.`,
    source: (kind: string, name: string) => `The policy comes from the ${kind} template ${name}; it is the one that is edited.`,
    current: (p: string | null) => (p === null ? 'New backing indices get no policy now.' : `New backing indices get the policy ${p} now.`),
    shared: (n: number) => `${n === 1 ? '1 data stream uses' : `${n} data streams use`} this template, so the change applies to all of them:`,
    moreShared: (n: number) => `and ${n} more`,
    send: 'Change the template',
    sending: 'Saving…',
    cancel: 'Cancel',
    noChange: 'The template already sets this policy; nothing would change.',
  };

  interface Props {
    apiBase: string;
    plan: IlmTemplatePlan;
    policy: string;
    onsaved: (template: string) => void;
    oncancel: () => void;
  }

  let { apiBase, plan, policy, onsaved, oncancel }: Props = $props();

  const gate = $derived(access.gate('templates.write', undefined, 'dialog'));
  let busy = $state(false);
  let error = $state<string | null>(null);

  const diff = $derived(plan.before && plan.after ? diffJson(plan.before, plan.after) : null);
  const kind = $derived((plan.source_kind ?? 'composable') as TemplateKind);

  async function send() {
    if (!plan.after || !plan.source_name) return;
    busy = true;
    error = null;
    try {
      await api.put(templatePath(apiBase, kind, plan.source_name), plan.after);
      onsaved(plan.source_name);
    } catch (e) {
      error = e instanceof ApiError ? e.message : e instanceof Error ? e.message : 'The request failed.';
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog
  title={TEXT.title(plan.source_name ?? '')}
  tone="warn"
  wide
  confirmLabel={busy ? TEXT.sending : TEXT.send}
  {busy}
  {error}
  confirmDisabled={gate.disabled || diff === null || !diff.changed}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  cancelLabel={TEXT.cancel}
  onconfirm={() => void send()}
  {oncancel}
>
  {#snippet reason()}<AccessReason action="templates.write" suffix="dialog" align="end" />{/snippet}
  <div class="form" data-testid="ilm-template-review">
    <p>{TEXT.intro(policy)}</p>
    <p class="muted">{TEXT.current(plan.current_policy)}</p>
    <p class="muted">{plan.adds_setting ? TEXT.adds(plan.source_name ?? '') : TEXT.source(plan.source_kind ?? '', plan.source_name ?? '')}</p>
    <p>{TEXT.shared(plan.shared_total)}</p>
    <ul class="names" data-testid="ilm-template-shared">
      {#each plan.shared_with as s (s)}<li class="mono">{s}</li>{/each}
      {#if plan.shared_total > plan.shared_with.length}<li>{TEXT.moreShared(plan.shared_total - plan.shared_with.length)}</li>{/if}
    </ul>
    {#if diff}
      {#if !diff.changed}<p class="muted">{TEXT.noChange}</p>{/if}
      <DocDiff parts={diff.parts} />
    {/if}
  </div>
</ConfirmDialog>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .form p {
    margin: 0;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .names {
    margin: 0;
    padding-left: 18px;
    max-height: 120px;
    overflow: auto;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
</style>
