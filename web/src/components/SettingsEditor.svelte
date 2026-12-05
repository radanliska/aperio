<script lang="ts">
  import Loading from './Loading.svelte';
  import { tick } from 'svelte';
  import { access } from '../lib/access.svelte';
  import { formatInt } from '../lib/format';
  import {
    buildRows,
    computeChanges,
    indexKeyHint,
    toPayload,
    validateKey,
    type SettingRow,
    type SettingValue,
    type SettingsEdits,
  } from '../lib/settingsedit.svelte';
  import AccessReason from './AccessReason.svelte';
  import ErrorView from './ErrorView.svelte';
  import IlmPolicyField from './IlmPolicyField.svelte';
  import SettingsReview from './SettingsReview.svelte';
  import VList from './VList.svelte';

  interface Props {
    /** Index settings only: the cluster settings have their own editor (`ClusterSettingsEditor`). */
    scope: 'index';
    /** Index name (dialog title). */
    entity: string;
    /** Settings set explicitly: the editable ones. */
    explicit: Record<string, unknown>;
    /** The staged edits; owned by the parent so it can tell whether a reload is safe. */
    edits: SettingsEdits;
    showDefaults: boolean;
    onshowdefaults: (on: boolean) => void;
    defaults: Record<string, unknown> | null;
    defaultsLoading: boolean;
    defaultsError: unknown;
    /** `…/api/c/<cluster>`: the policy list of the ILM policy field comes from here. */
    apiBase?: string;
    /** Sends the PUT and reloads; throws the ApiError. */
    apply: (payload: Record<string, SettingValue>) => Promise<void>;
  }

  let {
    scope,
    entity,
    explicit,
    edits,
    showDefaults,
    onshowdefaults,
    defaults,
    defaultsLoading,
    defaultsError,
    apiBase,
    apply,
  }: Props = $props();

  /** Asking the account's index privileges happens once per dialog; the verdict then greys the write controls. */
  const gate = $derived(access.gate('index.settings', entity));
  $effect(() => {
    void access.checkIndices([entity]);
  });

  let search = $state('');
  let editingKey = $state<string | null>(null);
  let editText = $state('');
  let addOpen = $state(false);
  let addKey = $state('');
  let addValue = $state('');
  let addError = $state('');
  let reviewOpen = $state(false);
  let applying = $state(false);
  let applyError = $state<unknown>(null);
  let notice = $state('');

  const rows = $derived(buildRows(explicit, showDefaults ? defaults : null, edits.edits, search));
  const result = $derived(computeChanges(explicit, edits.edits));
  const changes = $derived(result.changes);
  const errorCount = $derived(Object.keys(result.errors).length);
  const changeByKey = $derived(new Map(changes.map((c) => [c.key, c])));
  const explicitCount = $derived(Object.keys(explicit).length);

  function readOnly(key: string): string | null {
    const hint = indexKeyHint(key);
    return hint?.level === 'final' ? hint.text : null;
  }

  function startEdit(row: SettingRow) {
    const staged = edits.edits[row.key];
    editText = staged?.kind === 'set' ? staged.text : row.value;
    editingKey = row.key;
    void tick().then(() => document.getElementById('setting-edit-input')?.focus());
  }

  function saveEdit() {
    if (editingKey === null) return;
    edits.setText(editingKey, editText);
    editingKey = null;
    notice = '';
  }

  function stageAdd() {
    const key = addKey.trim();
    const problem = validateKey(key);
    if (problem) {
      addError = problem;
      return;
    }
    if (addValue.trim() === '') {
      addError = 'Enter a value.';
      return;
    }
    edits.setText(key, addValue);
    addKey = '';
    addValue = '';
    addError = '';
    addOpen = false;
    search = key;
    notice = '';
  }

  async function doApply() {
    applying = true;
    applyError = null;
    const sent = changes.length; // the reload below makes `changes` shrink
    try {
      await apply(toPayload(changes));
      edits.clear();
      reviewOpen = false;
      notice = `Applied ${sent} ${sent === 1 ? 'change' : 'changes'}; Elasticsearch acknowledged.`;
    } catch (e) {
      applyError = e;
    } finally {
      applying = false;
    }
  }

  function openReview() {
    applyError = null;
    reviewOpen = true;
  }

  const cellValue = (row: SettingRow): string => row.value;
</script>

<div class="editor">
  <div class="toolbar">
    <label class="search">
      <span class="sr">Search settings</span>
      <input type="search" placeholder="Search keys and values" bind:value={search} autocomplete="off" spellcheck="false" />
    </label>
    <label class="check">
      <input type="checkbox" checked={showDefaults} onchange={(e) => onshowdefaults(e.currentTarget.checked)} />
      Show defaults{defaults && showDefaults ? ` (${formatInt(Object.keys(defaults).length)})` : ''}
    </label>
    {#if defaultsLoading}<span class="muted"><Loading text="Loading defaults…" /></span>{/if}
    <button
      type="button"
      disabled={gate.disabled}
      aria-describedby={gate.describedby}
      title={gate.reason}
      onclick={() => (addOpen = !addOpen)}
      aria-expanded={addOpen}>Add setting</button
    >
    <AccessReason action="index.settings" scope={entity} />
    <span class="count" role="status">{formatInt(rows.length)} of {formatInt(explicitCount + (showDefaults && defaults ? Object.keys(defaults).length : 0))} shown</span>
  </div>

  {#if defaultsError}
    <ErrorView error={defaultsError} compact />
  {/if}

  {#if apiBase}
    <IlmPolicyField {apiBase} {explicit} {edits} disabled={gate.disabled} reason={gate.reason} />
  {/if}

  {#if addOpen}
    <form
      class="addform"
      onsubmit={(e) => {
        e.preventDefault();
        stageAdd();
      }}
    >
      <input
        type="text"
        aria-label="Setting name"
        placeholder="index.refresh_interval"
        bind:value={addKey}
        spellcheck="false"
        autocomplete="off"
      />
      <input type="text" aria-label="Setting value" placeholder="value" bind:value={addValue} spellcheck="false" autocomplete="off" />
      <button type="submit">Stage</button>
      <button type="button" onclick={() => ((addOpen = false), (addError = ''))}>Cancel</button>
      {#if addError}<span class="bad" role="alert">{addError}</span>{/if}
    </form>
  {/if}

  {#if edits.keys.length > 0}
    <div class="pending" role="status" data-testid="pending-bar">
      <strong>{changes.length}</strong>
      pending {changes.length === 1 ? 'change' : 'changes'}
      {#if errorCount > 0}<span class="bad">{errorCount} with an invalid value</span>{/if}
      <span class="spacer"></span>
      <button type="button" onclick={() => edits.clear()}>Discard all</button>
      <button
        type="button"
        class="primary"
        disabled={gate.disabled || changes.length === 0 || errorCount > 0}
        aria-describedby={gate.describedby}
        title={gate.reason}
        onclick={openReview}
      >
        Review and apply&hellip;
      </button>
    </div>
  {:else if notice}
    <div class="okbar" role="status">{notice}</div>
  {/if}

  <div class="head grid" role="presentation">
    <div>Setting</div>
    <div>Value</div>
    <div>Source</div>
    <div class="right">Actions</div>
  </div>

  {#if rows.length === 0}
    <p class="empty">{search.trim() ? 'No setting matches the search.' : 'No settings.'}</p>
  {:else}
    <VList items={rows} rowHeight={34} label="Settings" resetKey={search}>
      {#snippet row(r: SettingRow)}
        {@const staged = changeByKey.get(r.key)}
        {@const edit = edits.edits[r.key]}
        {@const err = result.errors[r.key]}
        {@const locked = readOnly(r.key)}
        <div class="grid line" class:pending-row={edit !== undefined} class:isdefault={r.source === 'default' && !edit}>
          <div class="key" title={r.key}><code>{r.key}</code></div>
          <div class="val">
            {#if editingKey === r.key}
              <input
                id="setting-edit-input"
                type="text"
                aria-label="New value of {r.key}"
                bind:value={editText}
                spellcheck="false"
                autocomplete="off"
                onkeydown={(e) => {
                  if (e.key === 'Enter') saveEdit();
                  else if (e.key === 'Escape') editingKey = null;
                }}
              />
            {:else if edit?.kind === 'reset'}
              <code class="del">{cellValue(r)}</code> <span class="muted">&rarr; default</span>
            {:else if edit?.kind === 'set'}
              {#if err}
                <code class="bad" title={err}>{edit.text}</code> <span class="bad">{err}</span>
              {:else if staged}
                {#if staged.old !== null}<code class="del">{staged.old}</code> <span class="muted">&rarr;</span>{/if}
                <code class="ins">{staged.new}</code>
              {:else}
                <code title={r.value}>{r.value}</code> <span class="muted">(unchanged)</span>
              {/if}
            {:else}
              <code title={r.value}>{r.value}</code>
            {/if}
          </div>
          <div class="src">
            {#if edit}
              <span class="tag edited">{staged ? (staged.kind === 'add' ? 'new' : staged.kind === 'reset' ? 'reset' : 'changed') : 'staged'}</span>
            {:else if r.source === 'default'}
              <span class="tag">default</span>
            {:else}
              <span class="tag set">set</span>
            {/if}
          </div>
          <div class="acts">
            {#if editingKey === r.key}
              <button type="button" onclick={saveEdit}>Stage</button>
              <button type="button" onclick={() => (editingKey = null)}>Cancel</button>
            {:else if locked}
              <span class="muted" title={locked}>read-only</span>
            {:else}
              <button
                type="button"
                disabled={gate.disabled}
                aria-describedby={gate.describedby}
                title={gate.reason}
                onclick={() => startEdit(r)}
                aria-label="Edit {r.key}">Edit</button
              >
              {#if edit}
                <button type="button" onclick={() => edits.discard(r.key)} aria-label="Undo staged change of {r.key}">Undo</button>
              {:else if r.source === 'set'}
                <button
                  type="button"
                  disabled={gate.disabled}
                  aria-describedby={gate.describedby}
                  title={gate.reason}
                  onclick={() => edits.reset(r.key)}
                  aria-label="Reset {r.key} to its default">Reset</button
                >
              {/if}
            {/if}
          </div>
        </div>
      {/snippet}
    </VList>
  {/if}
</div>

{#if reviewOpen}
  <SettingsReview
    {scope}
    {entity}
    {changes}
    {applying}
    error={applyError}
    onconfirm={() => void doApply()}
    oncancel={() => (reviewOpen = false)}
  />
{/if}

<style>
  .editor {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 12px;
    padding: 8px 16px;
  }
  .search input {
    width: 300px;
    max-width: 100%;
  }
  .check {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .muted {
    color: var(--text-muted);
  }
  .bad {
    color: var(--error);
  }
  .addform {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
    padding: 4px 16px 10px;
  }
  .addform input {
    width: 280px;
    max-width: 100%;
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .pending,
  .okbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 16px;
    background: var(--accent-soft);
    border-top: 1px solid var(--accent);
    border-bottom: 1px solid var(--accent);
  }
  .okbar {
    background: color-mix(in srgb, var(--ok) 14%, var(--surface));
    border-color: var(--ok);
  }
  .spacer {
    flex: 1;
  }
  .grid {
    display: grid;
    grid-template-columns: minmax(220px, 1.2fr) minmax(180px, 1.6fr) 90px 190px;
    align-items: center;
    column-gap: 8px;
    padding: 0 16px;
  }
  .head {
    height: 30px;
    background: var(--surface-2);
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
    font-size: 12px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
  }
  .right {
    text-align: right;
  }
  .line {
    height: 100%;
    border-bottom: 1px solid var(--row-border);
    background: var(--surface);
  }
  .line:hover {
    background: var(--row-hover);
  }
  .line.pending-row {
    background: var(--accent-soft);
  }
  .line.isdefault .key code,
  .line.isdefault .val code {
    color: var(--text-muted);
  }
  .key,
  .val {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  code {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .val input {
    width: 100%;
    font-family: var(--mono);
    font-size: 12.5px;
    padding: 2px 6px;
  }
  .del {
    color: var(--error);
    text-decoration: line-through;
  }
  .ins {
    color: var(--ok-text);
    font-weight: 600;
  }
  .tag {
    font-size: 11px;
    padding: 0 7px;
    border-radius: 9px;
    border: 1px solid var(--border);
    color: var(--text-muted);
    line-height: 17px;
  }
  .tag.set {
    color: var(--text);
  }
  .tag.edited {
    border-color: var(--accent);
    color: var(--text);
    background: var(--surface);
  }
  .acts {
    display: flex;
    gap: 6px;
    justify-content: flex-end;
  }
  .acts button {
    padding: 0 8px;
    font-size: 12.5px;
  }
  .empty {
    text-align: center;
    color: var(--text-muted);
    padding: 32px 16px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
