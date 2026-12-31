<script lang="ts" module>
  /** `view` opens read-only (with an Edit button), `edit` opens editable, `create` starts from a starter body, `clone` from an existing template under a new name. */
  export type EditorMode = 'view' | 'edit' | 'create' | 'clone';
</script>

<script lang="ts">
  import Loading from './Loading.svelte';
  // One template: the body in a JSON editor (validated while typing) next to a read-only summary of its
  // main fields and the simulate panel. Saving opens the review of the exact request.
  import { untrack } from 'svelte';
  import type { TemplateDetail } from '../api-types/TemplateDetail';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import {
    checkBody,
    cloneName,
    formatBody,
    starterBody,
    summarizeBody,
    templateNameProblem,
    templatePath,
    type NameProblem,
    type StarterKind,
    type TemplateKind,
    type TemplateSummary,
  } from '../lib/templates';
  import AccessReason from './AccessReason.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';
  import { createBodyComplete } from '../lib/consolecomplete';
  import TemplateReview from './TemplateReview.svelte';
  import TemplateSimulate from './TemplateSimulate.svelte';

  const TEXT = {
    back: 'Back to the list',
    kinds: { composable: 'composable index template', component: 'component template', legacy: 'legacy template' },
    title: {
      view: (kind: string, name: string) => `${name} (${kind})`,
      edit: (kind: string, name: string) => `Edit ${name} (${kind})`,
      create: (kind: string) => `New ${kind}`,
      clone: (kind: string, name: string) => `Clone of ${name} (${kind})`,
    },
    name: 'Template name',
    namePlaceholder: 'a name for the new template',
    nameProblem: {
      empty: 'Give the template a name.',
      too_long: 'The name is longer than 255 bytes.',
      dot: 'The name must not be . or ..',
      leading: 'The name must not start with _, - or +.',
      chars: 'The name must not contain spaces, commas, control characters, or any of / \\ * ? " < > | #.',
    } satisfies Record<NameProblem, string>,
    edit: 'Edit',
    save: 'Review and save…',
    saveBlockedJson: 'Fix the JSON first: saving is blocked while the body is invalid.',
    saveBlockedObject: 'The body must be a JSON object.',
    bodyLabel: 'Template body as JSON',
    loading: 'Reading the template…',
    legacyNote:
      'Legacy templates are read-only here. To replace one, create a composable template with the same index patterns and a higher priority, then delete the legacy one with the REST console.',
    cloneNote:
      'Elasticsearch refuses a template whose index patterns overlap those of another template with the same priority. Change the patterns or the priority before saving.',
    summary: {
      title: 'Summary',
      note: 'Read from the body in the editor; components add more (see Simulate).',
      patterns: 'Index patterns',
      priority: 'Priority',
      order: 'Order',
      composedOf: 'Composed of',
      dataStream: 'Data stream',
      version: 'Version',
      allowAutoCreate: 'Auto-create allowed',
      settings: 'Settings',
      fields: 'Mapped fields',
      aliases: 'Aliases',
      meta: '_meta',
      usedBy: 'Used by',
      none: '–',
      yes: 'yes',
      no: 'no',
      settingsCount: (n: number) => `${n} ${n === 1 ? 'key' : 'keys'}`,
      fieldsCount: (n: number) => `${n} ${n === 1 ? 'field' : 'fields'}`,
      noPatterns: 'none in the body',
      openComponent: (c: string) => `Open component template ${c}`,
      openUser: (c: string) => `Open composable template ${c}`,
      noUsers: 'no composable template',
    },
    hints: {
      priority:
        'When several templates match a new index name, the one with the highest priority applies alone. Overlapping patterns need different priorities. A missing priority counts as 0.',
      composedOf:
        'Component templates this template is built from, in order. Later ones override earlier ones, and the template’s own settings, mappings, and aliases override them all.',
      dataStream: 'A template with a data_stream object creates data streams (append-only time series) instead of plain indices. Its patterns must not collide with plain index names.',
      meta: 'A free-form object kept with the template (owner, description). Elasticsearch ignores it.',
      labels: {
        priority: 'About the priority',
        composedOf: 'About composed_of',
        dataStream: 'About data_stream',
        meta: 'About _meta',
      },
    },
  };

  interface Props {
    ctx: ClusterContext;
    kind: TemplateKind;
    /** The template to view, edit, or clone; empty when creating. */
    name: string;
    mode: EditorMode;
    starter?: StarterKind;
    /** True while the body or the new name differs from what was loaded. */
    dirty?: boolean;
    onclose: () => void;
    /** After Elasticsearch acknowledged a write. */
    onsaved: (name: string) => void;
    /** Opens another template (a component of this one) in the editor. */
    onopen: (kind: TemplateKind, name: string) => void;
  }

  let { ctx, kind, name, mode, starter, dirty = $bindable(false), onclose, onsaved, onopen }: Props = $props();
  const templateComplete = createBodyComplete({
    request: () => ({
      method: 'PUT',
      path: kind === 'component' ? '/_component_template/name' : kind === 'legacy' ? '/_template/name' : '/_index_template/name',
    }),
  });

  const apiBase = untrack(() => ctx.apiBase);
  const isNew = untrack(() => mode === 'create' || mode === 'clone');
  const defaultStarter = (k: TemplateKind): StarterKind => (k === 'component' ? 'component' : 'composable');

  let loading = $state(untrack(() => mode !== 'create'));
  let loadError = $state<unknown>(null);
  let text = $state('');
  let initialText = $state('');
  let newName = $state(untrack(() => (mode === 'clone' ? cloneName(name) : '')));
  let editing = $state(untrack(() => mode === 'edit'));
  let usedBy = $state<string[]>([]);
  let valid = $state(true);
  let reviewing = $state(false);
  let summary = $state<TemplateSummary | null>(null);

  const readOnly = $derived(kind === 'legacy' || (!isNew && !editing));
  const checked = $derived(checkBody(text));
  const bodyOk = $derived(checked.ok);
  const finalName = $derived(isNew ? newName.trim() : name);
  const nameProblem = $derived(isNew ? templateNameProblem(finalName) : null);
  // Typing the name of a new template shows its problem only after something was typed.
  const showNameProblem = $derived(nameProblem !== null && !(nameProblem === 'empty' && newName === ''));
  const canSave = $derived(!readOnly && !loading && loadError === null && bodyOk && valid && nameProblem === null);
  const blocked = $derived(
    readOnly || loading ? '' : !checked.ok ? (checked.problem === 'not_object' ? TEXT.saveBlockedObject : TEXT.saveBlockedJson) : '',
  );

  $effect(() => {
    dirty = !loading && (text !== initialText || (isNew && newName !== (mode === 'clone' ? cloneName(name) : '')));
  });

  $effect(() => {
    const c = checked;
    if (c.ok) summary = summarizeBody(kind, c.body);
  });

  $effect(() => {
    if (mode === 'create') {
      const body = starterBody(starter ?? defaultStarter(kind));
      untrack(() => {
        text = body;
        initialText = body;
      });
      return;
    }
    const ctl = new AbortController();
    api
      .get<TemplateDetail>(templatePath(apiBase, kind, name), undefined, ctl.signal)
      .then((d) => {
        usedBy = d.used_by;
        const body = formatBody(d.body);
        text = body;
        initialText = body;
      })
      .catch((e: unknown) => {
        if (!ctl.signal.aborted) loadError = e;
      })
      .finally(() => {
        if (!ctl.signal.aborted) loading = false;
      });
    return () => ctl.abort();
  });

  function title(): string {
    const k = TEXT.kinds[kind];
    if (mode === 'create') return TEXT.title.create(k);
    if (mode === 'clone') return TEXT.title.clone(k, name);
    return editing ? TEXT.title.edit(k, name) : TEXT.title.view(k, name);
  }

  // Starting an edit and saving both lead to a write: a known refusal turns them off.
  const gate = $derived(access.gate('templates.write', undefined, 'editor'));

  function review() {
    if (canSave) reviewing = true;
  }
</script>

<div class="editor" data-testid="tpl-editor" data-mode={mode}>
  <div class="head">
    <button type="button" onclick={onclose} data-testid="tpl-back">{TEXT.back}</button>
    <h2 data-testid="tpl-editor-title">{title()}</h2>
    <span class="spacer"></span>
    {#if !isNew && kind !== 'legacy' && !editing && !loading && loadError === null}
      <button
        type="button"
        disabled={gate.disabled}
        aria-describedby={gate.describedby}
        title={gate.reason}
        onclick={() => (editing = true)}
        data-testid="tpl-start-edit">{TEXT.edit}</button
      >
    {/if}
    {#if !readOnly}
      <button
        type="button"
        class="primary"
        disabled={!canSave || gate.disabled}
        aria-describedby={gate.describedby}
        title={gate.reason}
        onclick={review}
        data-testid="tpl-save">{TEXT.save}</button
      >
    {/if}
    {#if kind !== 'legacy'}<AccessReason action="templates.write" suffix="editor" align="end" />{/if}
  </div>

  {#if isNew}
    <div class="namebar">
      <label>
        <span>{TEXT.name}</span>
        <input
          type="text"
          bind:value={newName}
          placeholder={TEXT.namePlaceholder}
          autocomplete="off"
          spellcheck="false"
          aria-invalid={showNameProblem}
          data-testid="tpl-name"
        />
      </label>
      {#if showNameProblem && nameProblem}<span class="problem" role="alert" data-testid="tpl-name-problem">{TEXT.nameProblem[nameProblem]}</span>{/if}
    </div>
  {/if}
  {#if mode === 'clone' && kind === 'composable'}<p class="note" data-testid="tpl-clone-note">{TEXT.cloneNote}</p>{/if}
  {#if kind === 'legacy'}<p class="note" data-testid="tpl-legacy-note">{TEXT.legacyNote}</p>{/if}
  {#if blocked}<p class="problem" role="status" data-testid="tpl-save-blocked">{blocked}</p>{/if}

  {#if loading}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else if loadError}
    <div class="state"><ErrorView error={loadError} /></div>
  {:else}
    <div class="cols">
      <div class="left">
        <JsonEditor
          bind:value={text}
          bind:valid
          {readOnly}
          ariaLabel={TEXT.bodyLabel}
          height="min(60vh, 34rem)"
          onsubmit={review}
          testid="tpl-json"
          complete={templateComplete}
        />
      </div>
      <aside class="right">
        {#if summary}
          <section class="summary" aria-labelledby="tpl-summary-title" data-testid="tpl-summary">
            <h3 id="tpl-summary-title">{TEXT.summary.title}</h3>
            <p class="note">{TEXT.summary.note}</p>
            <dl>
              {#if kind !== 'component'}
                <dt>{TEXT.summary.patterns}</dt>
                <dd class="mono" data-testid="tpl-sum-patterns">{summary.patterns.join(', ') || TEXT.summary.noPatterns}</dd>
              {/if}
              {#if kind === 'composable'}
                <dt>{TEXT.summary.priority}<Hint text={TEXT.hints.priority} label={TEXT.hints.labels.priority} /></dt>
                <dd data-testid="tpl-sum-priority">{summary.priority ?? TEXT.summary.none}</dd>
                <dt>{TEXT.summary.composedOf}<Hint text={TEXT.hints.composedOf} label={TEXT.hints.labels.composedOf} /></dt>
                <dd data-testid="tpl-sum-composed">
                  {#each summary.composedOf as c, i (i + c)}
                    <button type="button" class="link mono" title={TEXT.summary.openComponent(c)} onclick={() => onopen('component', c)} data-testid="tpl-sum-component">{c}</button>{i < summary.composedOf.length - 1 ? ', ' : ''}
                  {:else}
                    {TEXT.summary.none}
                  {/each}
                </dd>
                <dt>{TEXT.summary.dataStream}<Hint text={TEXT.hints.dataStream} label={TEXT.hints.labels.dataStream} /></dt>
                <dd data-testid="tpl-sum-datastream">{summary.dataStream ? TEXT.summary.yes : TEXT.summary.no}</dd>
                <dt>{TEXT.summary.allowAutoCreate}</dt>
                <dd>{summary.allowAutoCreate === null ? TEXT.summary.none : summary.allowAutoCreate ? TEXT.summary.yes : TEXT.summary.no}</dd>
              {/if}
              {#if kind === 'legacy'}
                <dt>{TEXT.summary.order}</dt>
                <dd>{summary.order ?? TEXT.summary.none}</dd>
              {/if}
              <dt>{TEXT.summary.version}</dt>
              <dd>{summary.version ?? TEXT.summary.none}</dd>
              <dt>{TEXT.summary.settings}</dt>
              <dd data-testid="tpl-sum-settings">{TEXT.summary.settingsCount(summary.settingsCount)}</dd>
              <dt>{TEXT.summary.fields}</dt>
              <dd data-testid="tpl-sum-fields">{TEXT.summary.fieldsCount(summary.fieldCount)}</dd>
              <dt>{TEXT.summary.aliases}</dt>
              <dd class="mono" data-testid="tpl-sum-aliases">{summary.aliases.join(', ') || TEXT.summary.none}</dd>
              <dt>{TEXT.summary.meta}<Hint text={TEXT.hints.meta} label={TEXT.hints.labels.meta} /></dt>
              <dd class="mono" data-testid="tpl-sum-meta">{summary.meta ? JSON.stringify(summary.meta) : TEXT.summary.none}</dd>
              {#if kind === 'component' && !isNew}
                <dt>{TEXT.summary.usedBy}</dt>
                <dd data-testid="tpl-sum-usedby">
                  {#each usedBy as u, i (u)}
                    <button type="button" class="link mono" title={TEXT.summary.openUser(u)} onclick={() => onopen('composable', u)}>{u}</button>{i < usedBy.length - 1 ? ', ' : ''}
                  {:else}
                    {TEXT.summary.noUsers}
                  {/each}
                </dd>
              {/if}
            </dl>
          </section>
        {/if}
        {#if kind === 'composable'}
          <TemplateSimulate
            {apiBase}
            {bodyOk}
            getBody={() => (checked.ok ? checked.body : null)}
            existingName={isNew ? undefined : name}
            currentName={finalName}
          />
        {/if}
      </aside>
    </div>
  {/if}
</div>

{#if reviewing && checked.ok}
  <TemplateReview
    {apiBase}
    {kind}
    name={finalName}
    body={checked.body}
    create={isNew}
    onsaved={(n) => {
      reviewing = false;
      onsaved(n);
    }}
    oncancel={() => (reviewing = false)}
  />
{/if}

<style>
  .editor {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 16px 16px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  h2 {
    margin: 0;
    font-size: 17px;
    overflow-wrap: anywhere;
  }
  .spacer {
    flex: 1;
  }
  .primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .primary:disabled {
    opacity: 0.5;
  }
  .namebar {
    display: flex;
    gap: 12px;
    align-items: center;
    flex-wrap: wrap;
  }
  .namebar label {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .namebar input {
    width: 320px;
    max-width: 100%;
    font-family: var(--mono);
  }
  .problem {
    margin: 0;
    color: var(--error);
    font-size: 13px;
  }
  .note {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .state {
    padding: 30px 0;
    text-align: center;
    color: var(--text-muted);
  }
  .cols {
    display: grid;
    grid-template-columns: minmax(0, 3fr) minmax(0, 2fr);
    gap: 16px;
    align-items: start;
  }
  .right {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  .summary h3 {
    margin: 0;
    font-size: 15px;
  }
  dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 4px 12px;
    margin: 6px 0 0;
  }
  dt {
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .link {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  @media (max-width: 900px) {
    .cols {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
