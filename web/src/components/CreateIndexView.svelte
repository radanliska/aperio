<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import type { CreateIndexAck } from '../api-types/CreateIndexAck';
  import {
    applyMappingTemplate,
    canReview,
    checkJson,
    emptyForm,
    forbiddenChars,
    formProblems,
    formToJson,
    jsonToForm,
    MAPPING_TEMPLATES,
    defaultCreateState,
    REPLICAS_MAX,
    requestPreview,
    SHARDS_MAX,
    type CountProblem,
    type CreateForm,
    type FitReason,
    type MappingTemplateId,
    type NameProblem,
  } from '../lib/createindex';
  import { access } from '../lib/access.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { checkIndicesSoon } from '../lib/indexCheck';
  import { clusterHash } from '../lib/route';
  import { validateValue } from '../lib/settingscat';
  import AccessReason from './AccessReason.svelte';
  import CreateAliases from './CreateAliases.svelte';
  import CreateReview from './CreateReview.svelte';
  import CreateSettingsRows from './CreateSettingsRows.svelte';
  import CreateStartFrom from './CreateStartFrom.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: 'Create index',
    intro:
      'Create an index with its own settings, mappings, and aliases. Nothing is sent until you have reviewed the exact request. Elasticsearch checks everything and has the last word: its answer is shown as it comes.',
    name: 'Index name',
    namePlaceholder: 'for example logs-2026.11',
    nameHint:
      'Lowercase, up to 255 bytes, no spaces, commas, wildcards or any of \\ / ? " < > | # :, it must not start with _, - or +, and it must not be . or ..',
    nameEmpty: 'Enter a name for the index.',
    nameProblems: {
      empty: 'A name is required',
      too_long: 'At most 255 bytes',
      dot: 'Must not be . or ..',
      leading: 'Must not start with _, - or +',
      uppercase: 'Must be lowercase',
      wildcard: 'A wildcard (*) is not allowed',
      chars: 'Contains characters that are not allowed',
    } satisfies Record<NameProblem, string>,
    chars: (chars: string[]) => `Not allowed: ${chars.join(' ')}`,
    shards: 'Shards',
    shardsHint: `The number of primary shards. It cannot be changed after the index exists (only by splitting, shrinking, or reindexing). Leave it empty to take the value of a template that applies, or Elasticsearch's default of 1. Whole number, 1 to ${SHARDS_MAX}.`,
    replicas: 'Replicas',
    replicasHint: `Copies of every primary shard, on other nodes. 0 means no copy: the index turns yellow or stays safe from nothing if a node is lost. It can be changed later. Leave it empty to take the value of a template that applies, or Elasticsearch's default of 1. Whole number, 0 to ${REPLICAS_MAX}.`,
    shardsPlaceholder: '1',
    replicasPlaceholder: '1',
    count: {
      not_integer: 'Enter a whole number',
      too_low: 'Too low',
      too_high: 'Too high',
    } satisfies Record<CountProblem, string>,
    mappings: 'Mappings',
    mappingsHint:
      'The fields of the index and their types, as JSON, for example {"properties": {"title": {"type": "text"}}}. Leave it empty to let Elasticsearch guess types from the first documents (dynamic mapping) or take them from a template.',
    mappingsLabel: 'Mappings as JSON',
    mappingsStart: 'Start the mappings from',
    mappingsStartNone: 'Choose a skeleton…',
    mappingsStartLabel: 'Start the mappings from a skeleton',
    mappingTemplates: Object.fromEntries(MAPPING_TEMPLATES.map((t) => [t.id, t.label])) as Record<MappingTemplateId, string>,
    mappingsNot: { invalid: 'The mappings are not valid JSON (see the editor).', not_object: 'The mappings must be a JSON object.' },
    toJson: 'Edit as JSON',
    toForm: 'Back to the form',
    jsonHint:
      'The whole request body as one JSON document with settings, mappings, and aliases. The form and the JSON stay in step: the form always becomes JSON, and JSON becomes the form again when the form can show everything in it.',
    jsonLabel: 'Request body as JSON',
    jsonIssues: {
      invalid: 'The JSON is not valid yet: fix the error shown below the editor.',
      not_object: 'The body must be a JSON object.',
      extra_keys: (keys: string[]) => `Only "settings", "mappings", and "aliases" are sent. Remove: ${keys.join(', ')}.`,
      part_not_object: (keys: string[]) => `These must be JSON objects: ${keys.join(', ')}.`,
    },
    unfitTitle: 'This JSON contains settings the form cannot show.',
    unfitKeep: 'Your JSON is unchanged. Keep editing it here, or simplify it to go back to the form.',
    unfit: (r: FitReason) => {
      switch (r.code) {
        case 'invalid_json':
          return 'The JSON is not valid.';
        case 'not_object':
          return 'The body is not an object.';
        case 'part_not_object':
          return `"${r.part}" is not an object.`;
        case 'setting_value':
          return `The setting ${r.key} has a value that is not a single text, number, or true/false.`;
        case 'alias_not_object':
          return `The alias ${r.alias} is not an object.`;
        case 'alias_key':
          return `The alias ${r.alias} has ${r.key}, which the form does not offer.`;
      }
    },
    extraKept: (keys: string[]) =>
      `The form keeps these top-level keys of the JSON but does not send them: ${keys.join(', ')}. Remove them in the JSON to continue.`,
    fieldsDuplicate: 'Shards or replicas are also listed as settings below. Remove one of them.',
    review: 'Review…',
    reviewBlocked: 'Fix the marked fields to review the request.',
    reset: 'Clear the form',
    doneTitle: (name: string) => `Index ${name} was created`,
    doneAck: (a: CreateIndexAck) =>
      a.acknowledged
        ? a.shards_acknowledged
          ? 'Elasticsearch acknowledged the request and the shards have started.'
          : 'Elasticsearch acknowledged the request; the shards had not all started when it answered.'
        : 'Elasticsearch did not acknowledge the request in time; check the index before relying on it.',
    open: 'Open the index',
    aliasesLink: 'See its aliases',
    another: 'Create another index',
  };

  let { ctx }: { ctx: ClusterContext } = $props();

  // The form, mode, step, and result live in the ClusterContext: they survive switching tabs.
  const st = $derived(ctx.createState);

  const problems = $derived(formProblems(st.form, validateValue));
  const json = $derived(checkJson(st.jsonText));
  const nameOk = $derived(problems.name.length === 0);
  const ready = $derived(st.mode === 'form' ? canReview(problems) : json.ok && nameOk);

  let unfit = $state.raw<FitReason[] | null>(null);

  // Editing the JSON makes an earlier "cannot show" verdict stale.
  $effect(() => {
    void st.jsonText;
    unfit = null;
  });

  const typedName = $derived(st.form.name.trim());

  // The create privilege depends on the name: ask once the typed name is valid (after a pause).
  $effect(() => checkIndicesSoon(typedName !== '' && nameOk ? [typedName] : []));
  const createGate = $derived(
    typedName !== '' && nameOk ? access.gate('index.create', typedName) : { disabled: false, reason: undefined, describedby: undefined },
  );
  const describedBy = $derived([ready ? undefined : 'create-blocked', createGate.describedby].filter(Boolean).join(' ') || undefined);
  const nameChars = $derived(forbiddenChars(typedName));

  function commit(next: CreateForm) {
    st.form = next;
    if (st.mode === 'json') st.jsonText = formToJson(next);
  }

  function toJson() {
    st.jsonText = formToJson(st.form);
    st.mode = 'json';
    unfit = null;
  }

  function toForm() {
    const result = jsonToForm(st.jsonText, st.form.name);
    if (result.ok) {
      st.form = result.form;
      st.mode = 'form';
      unfit = null;
    } else {
      unfit = result.reasons;
    }
  }

  function chooseSkeleton(event: Event) {
    const select = event.currentTarget as HTMLSelectElement;
    const id = select.value as MappingTemplateId | '';
    if (id !== '') commit(applyMappingTemplate(st.form, id));
    select.value = '';
  }

  const review = $derived(
    st.mode === 'form'
      ? requestPreview(st.form.name, st.form)
      : { method: 'PUT' as const, path: `/${encodeURIComponent(typedName)}`, body: JSON.stringify(json.ok ? json.body : {}, null, 2) },
  );

  function sent(ack: CreateIndexAck) {
    st.created = { name: typedName, ack };
    st.step = 'done';
    void ctx.refreshNow();
  }

  function another() {
    Object.assign(st, defaultCreateState());
    st.form = emptyForm();
    unfit = null;
  }

  function jsonIssueText(): string {
    if (json.ok) return '';
    switch (json.issue) {
      case 'invalid':
        return TEXT.jsonIssues.invalid;
      case 'not_object':
        return TEXT.jsonIssues.not_object;
      case 'extra_keys':
        return TEXT.jsonIssues.extra_keys(json.detail);
      case 'part_not_object':
        return TEXT.jsonIssues.part_not_object(json.detail);
    }
  }
</script>

<div class="create" data-testid="create-view">
  <h2>{TEXT.title}</h2>
  {#if st.step === 'done' && st.created}
    <section class="done" aria-labelledby="create-done-title" data-testid="create-done">
      <h3 id="create-done-title" role="status">{TEXT.doneTitle(st.created.name)}</h3>
      <p>{TEXT.doneAck(st.created.ack)}</p>
      <div class="buttons">
        <a class="btn primary" href={entityHref(ctx.id, 'index', st.created.name)} data-testid="create-open-index">{TEXT.open}</a>
        <a class="btn" href={clusterHash(ctx.id, 'aliases')} data-testid="create-open-aliases">{TEXT.aliasesLink}</a>
        <button type="button" onclick={another} data-testid="create-another">{TEXT.another}</button>
      </div>
    </section>
  {:else if st.step === 'review'}
    <CreateReview
      apiBase={ctx.apiBase}
      name={typedName}
      path={review.path}
      body={review.body}
      onsent={sent}
      onback={() => (st.step = 'edit')}
    />
  {:else}
    <p class="intro">{TEXT.intro}</p>
    <form class="form" onsubmit={(e) => e.preventDefault()} data-testid="create-form">
      <div class="field">
        <label class="lbl" for="create-name">{TEXT.name}<Hint text={TEXT.nameHint} label="About index names" /></label>
        <input
          id="create-name"
          type="text"
          class="mono"
          bind:value={st.form.name}
          placeholder={TEXT.namePlaceholder}
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          aria-invalid={typedName !== '' && !nameOk ? true : undefined}
          aria-describedby="create-name-msg"
          data-testid="create-name"
        />
        <div id="create-name-msg" data-testid="create-name-msg">
          {#if typedName === ''}
            <span class="muted">{TEXT.nameEmpty}</span>
          {:else if !nameOk}
            <ul class="errs" role="alert" data-testid="create-name-errors">
              {#each problems.name as code (code)}
                <li data-code={code}>{TEXT.nameProblems[code]}{code === 'chars' ? `. ${TEXT.chars(nameChars)}` : ''}</li>
              {/each}
            </ul>
          {/if}
        </div>
      </div>

      <CreateStartFrom
        apiBase={ctx.apiBase}
        clusterId={ctx.id}
        bind:startFrom={st.startFrom}
        bind:source={st.source}
        form={st.form}
        oncopy={commit}
      />

      <div class="modebar">
        <button type="button" aria-pressed={st.mode === 'json'} onclick={st.mode === 'form' ? toJson : toForm} data-testid="create-json-toggle">
          {st.mode === 'form' ? TEXT.toJson : TEXT.toForm}
        </button>
        <Hint text={TEXT.jsonHint} label="About editing as JSON" />
        <button type="button" class="link clear" onclick={another} data-testid="create-reset">{TEXT.reset}</button>
      </div>

      {#if st.mode === 'form'}
        {#if problems.extraKeys.length > 0}
          <p class="err" role="alert" data-testid="create-extra">{TEXT.extraKept(problems.extraKeys)}</p>
        {/if}
        {#if problems.duplicateOfFields}
          <p class="err" role="alert">{TEXT.fieldsDuplicate}</p>
        {/if}
        <div class="two">
          <div class="field">
            <label class="lbl" for="create-shards">{TEXT.shards}<Hint text={TEXT.shardsHint} label="About shards" /></label>
            <input
              id="create-shards"
              type="number"
              min="1"
              max={SHARDS_MAX}
              step="1"
              inputmode="numeric"
              value={st.form.shards}
              oninput={(e) => (st.form.shards = e.currentTarget.value)}
              placeholder={TEXT.shardsPlaceholder}
              aria-invalid={problems.shards ? true : undefined}
              aria-describedby="create-shards-msg"
              data-testid="create-shards"
            />
            <span class="err" id="create-shards-msg" role="alert" data-testid="create-shards-error">{problems.shards ? TEXT.count[problems.shards] : ''}</span>
          </div>
          <div class="field">
            <label class="lbl" for="create-replicas">{TEXT.replicas}<Hint text={TEXT.replicasHint} label="About replicas" /></label>
            <input
              id="create-replicas"
              type="number"
              min="0"
              max={REPLICAS_MAX}
              step="1"
              inputmode="numeric"
              value={st.form.replicas}
              oninput={(e) => (st.form.replicas = e.currentTarget.value)}
              placeholder={TEXT.replicasPlaceholder}
              aria-invalid={problems.replicas ? true : undefined}
              aria-describedby="create-replicas-msg"
              data-testid="create-replicas"
            />
            <span class="err" id="create-replicas-msg" role="alert" data-testid="create-replicas-error">{problems.replicas ? TEXT.count[problems.replicas] : ''}</span>
          </div>
        </div>

        <CreateSettingsRows bind:form={st.form} problems={problems.rows} />

        <div class="field" data-testid="create-mappings-field">
          <div class="maphead">
            <span class="lbl">{TEXT.mappings}<Hint text={TEXT.mappingsHint} label="About mappings" /></span>
            <select aria-label={TEXT.mappingsStartLabel} onchange={chooseSkeleton} data-testid="create-mapping-template">
              <option value="">{TEXT.mappingsStartNone}</option>
              {#each MAPPING_TEMPLATES as t (t.id)}
                <option value={t.id}>{TEXT.mappingTemplates[t.id]}</option>
              {/each}
            </select>
          </div>
          <JsonEditor bind:value={st.form.mappings} ariaLabel={TEXT.mappingsLabel} height="14rem" testid="create-mappings" placeholder={'{"properties": {"title": {"type": "text"}}}'} />
          {#if problems.mappings === 'not_object'}
            <span class="err" role="alert">{TEXT.mappingsNot.not_object}</span>
          {/if}
        </div>

        <CreateAliases bind:form={st.form} problems={problems.aliases} />
      {:else}
        <div class="field" data-testid="create-json-field">
          <span class="lbl">{TEXT.jsonLabel}</span>
          <JsonEditor bind:value={st.jsonText} ariaLabel={TEXT.jsonLabel} height="22rem" testid="create-json" placeholder={'{"settings": {}, "mappings": {}, "aliases": {}}'} />
          {#if !json.ok && json.issue !== 'invalid'}
            <p class="err" role="alert" data-testid="create-json-issue">{jsonIssueText()}</p>
          {/if}
        </div>
        {#if unfit}
          <div class="unfit" role="alert" data-testid="create-unfit">
            <strong>{TEXT.unfitTitle}</strong>
            <ul>
              {#each unfit as reason, i (i)}
                <li>{TEXT.unfit(reason)}</li>
              {/each}
            </ul>
            <span>{TEXT.unfitKeep}</span>
          </div>
        {/if}
      {/if}

      <div class="buttons">
        <button
          type="button"
          class="primary"
          disabled={!ready || createGate.disabled}
          aria-describedby={describedBy}
          title={createGate.reason}
          onclick={() => (st.step = 'review')}
          data-testid="create-review-open">{TEXT.review}</button
        >
        {#if createGate.disabled}<AccessReason action="index.create" scope={typedName} />{/if}
        {#if !ready}
          <span class="muted" id="create-blocked" data-testid="create-blocked">{TEXT.reviewBlocked}</span>
        {/if}
      </div>
    </form>
  {/if}
</div>

<style>
  .create {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 12px 16px 32px;
    max-width: 62rem;
    width: 100%;
    box-sizing: border-box;
  }
  h2 {
    margin: 0 0 6px;
    font-size: 18px;
  }
  h3 {
    margin: 0;
    font-size: 16px;
  }
  .intro {
    margin: 0 0 12px;
    color: var(--text-muted);
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }
  .lbl {
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .mono {
    font-family: var(--mono);
    font-size: 13px;
  }
  .field > input {
    width: 100%;
    box-sizing: border-box;
  }
  input[type='number'] {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 4px 8px;
  }
  .two {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
    max-width: 30rem;
  }
  @media (max-width: 520px) {
    .two {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .errs {
    margin: 0;
    padding-left: 18px;
    color: var(--error);
    font-size: 12.5px;
  }
  .err {
    color: var(--error);
    font-size: 12.5px;
    margin: 0;
  }
  .err:empty {
    display: none;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .modebar {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .clear {
    margin-left: auto;
    font-size: 12.5px;
  }
  .maphead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }
  .unfit {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 8px 12px;
    border: 1px solid var(--warn);
    border-radius: 6px;
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  .unfit ul {
    margin: 0;
    padding-left: 18px;
  }
  .buttons {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
    align-items: center;
  }
  .done {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .done p {
    margin: 0;
  }
  .btn {
    display: inline-block;
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 2px 10px;
    text-decoration: none;
    color: var(--text);
    background: var(--surface);
  }
  .btn.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    padding: 6px 16px;
    font-weight: 600;
  }
</style>
