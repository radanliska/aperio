<script lang="ts">
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { ClusterSettings } from '../api-types/ClusterSettings';
  import type { ClusterSettingsAck } from '../api-types/ClusterSettingsAck';
  import type { ClusterSettingsUpdate } from '../api-types/ClusterSettingsUpdate';
  import type { RelocationSettings } from '../api-types/RelocationSettings';
  import { access } from '../lib/access.svelte';
  import { refusalText, type ActionId } from '../lib/access';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import {
    CANNOT_EDIT_HELP,
    limitChanges,
    limitRows,
    resetState,
    stageLimit,
    targetNote,
    type LimitRow,
  } from '../lib/limits';
  import { settingItems, whyNothingMoves } from '../lib/relocating';
  import { relocatingViewFor } from '../lib/relocating.svelte';
  import { clusterHash } from '../lib/route';
  import { SettingsEdits, toPayload, type ClusterTarget } from '../lib/settingsedit.svelte';
  import { controlFor, selectOptions, typeHint, valueHint } from '../lib/settingscat';
  import AccessReason from './AccessReason.svelte';
  import Hint from './Hint.svelte';
  import SettingsReview from './SettingsReview.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  // Shared with the Planned tab, whose time estimate needs the recovery limits.
  const rv = untrack(() => relocatingViewFor(ctx));
  let settings = $state.raw<RelocationSettings | null>(null);
  let error = $state<string | null>(null);

  // Edit mode: the explicit values of both targets (they decide what a change or a reset means),
  // the staged edits, and the write target (persistent unless the user chooses otherwise).
  let editing = $state(false);
  let explicit = $state.raw<ClusterSettings | null>(null);
  let explicitError = $state<string | null>(null);
  const edits = new SettingsEdits();
  let target = $state<ClusterTarget>('persistent');
  let reviewOpen = $state(false);
  let applying = $state(false);
  let applyError = $state<unknown>(null);
  let notice = $state('');

  async function load() {
    try {
      settings = await api.get<RelocationSettings>(`${untrack(() => ctx.apiBase)}/relocations/settings`);
      rv.settings = settings.settings;
      error = null;
    } catch (e) {
      error = refusalText(e) ?? (e instanceof Error ? e.message : 'Could not load the settings.');
    }
  }

  async function loadExplicit() {
    try {
      explicit = await api.get<ClusterSettings>(`${untrack(() => ctx.apiBase)}/settings`);
      explicitError = null;
    } catch (e) {
      explicitError = refusalText(e) ?? (e instanceof Error ? e.message : 'Could not load the cluster settings.');
    }
  }

  // The settings rarely change: follow the refresh loop, but never more often than every 15 s, and
  // never under the feet of someone who is editing.
  $effect(() =>
    followRefresh(
      ctx.refreshMs,
      (h) => ctx.onInvalidate(h),
      () => {
        if (editing && (edits.keys.length > 0 || reviewOpen)) return;
        void load();
        if (editing) void loadExplicit();
      },
      15_000,
    ),
  );
  $effect(() => {
    untrack(() => void load());
  });

  // The incoming and outgoing limits default to the combined one: show them only when set explicitly.
  const items = $derived(
    settingItems(settings?.settings ?? []).filter(
      (i) => !(i.key.endsWith('incoming_recoveries') || i.key.endsWith('outgoing_recoveries')) || i.changed,
    ),
  );
  const why = $derived(whyNothingMoves(items));

  // `can_edit` is false only when ES said the account lacks the privilege; null (unknown) stays editable.
  const canEdit = $derived(settings?.can_edit !== false);
  // The same privilege as the cluster settings: a refusal of either one greys the editor.
  const limitsAction = $derived<ActionId>(access.can('relocating.limits').allowed === false ? 'relocating.limits' : 'settings.write');
  const gate = $derived(access.gate(limitsAction));
  const editorGate = $derived(access.gate(limitsAction, undefined, 'editor'));
  const rows = $derived(limitRows(settings?.settings ?? []));
  const persistent = $derived(explicit?.persistent ?? {});
  const transient = $derived(explicit?.transient ?? {});
  const result = $derived(limitChanges(edits, target, persistent, transient));
  const changes = $derived(result.changes);
  const errorCount = $derived(Object.keys(result.errors).length);
  const changeByKey = $derived(new Map(changes.map((c) => [c.key, c])));
  const clusterName = $derived(ctx.summary?.cluster_name ?? ctx.id);
  const kindLabel = { add: 'set', modify: 'changed', reset: 'reset' } as const;

  function startEdit() {
    notice = '';
    edits.clear();
    target = 'persistent';
    editing = true;
    void loadExplicit();
    void load();
  }

  function stopEdit() {
    editing = false;
    reviewOpen = false;
    edits.clear();
  }

  function openReview() {
    applyError = null;
    reviewOpen = true;
  }

  async function doApply() {
    applying = true;
    applyError = null;
    const sent = changes.length;
    const to = target;
    try {
      const body: ClusterSettingsUpdate = { [to]: toPayload(changes) };
      await api.put<ClusterSettingsAck>(`${untrack(() => ctx.apiBase)}/settings`, body);
      stopEdit();
      notice = `Applied ${sent} ${sent === 1 ? 'change' : 'changes'} to the ${to} settings; Elasticsearch acknowledged.`;
      // The strip reloads; the summary can change too (allocation settings start or stop moves).
      await load();
      void ctx.refreshNow();
    } catch (e) {
      applyError = e;
    } finally {
      applying = false;
    }
  }

  const textOf = (r: LimitRow): string => {
    const e = edits.edits[r.key];
    return e?.kind === 'set' ? e.text : r.value;
  };
  const onKeydown = (e: KeyboardEvent, r: LimitRow) => {
    if (e.key === 'Escape' && edits.has(r.key)) {
      e.preventDefault();
      e.stopPropagation();
      edits.discard(r.key);
    }
  };
</script>

<div class="strip" data-testid="reloc-settings" aria-label="Throttling and rebalancing settings">
  <span class="head">Limits</span>
  {#if error && settings === null}
    <span class="muted">unavailable: {error}</span>
  {:else if settings === null}
    <span class="muted"><Loading text="Loading…" /></span>
  {:else}
    {#each items as i (i.key)}
      <span class="item" class:changed={i.changed} class:blocking={i.blocking} title={i.help} data-key={i.key}>
        <span class="k">{i.label}</span>
        <b class="v">{i.value}</b>
        {#if i.changed}<span class="src">{i.source}</span>{/if}
      </span>
    {/each}
    <span class="grow"></span>
    {#if !editing}
      <a class="all" href={clusterHash(ctx.id, 'settings')} data-testid="limits-all-settings">All cluster settings</a>
      <span class="editwrap">
        <button
          type="button"
          onclick={startEdit}
          disabled={!canEdit || gate.disabled}
          data-testid="limits-edit"
          aria-describedby={!canEdit ? 'limits-cannot-edit' : gate.describedby}
          title={canEdit ? gate.reason : undefined}
        >
          Edit limits
        </button>
        {#if !canEdit}
          <span id="limits-cannot-edit" class="sr">{CANNOT_EDIT_HELP}</span>
          <Hint text={CANNOT_EDIT_HELP} label="Why the limits cannot be edited" align="end" />
        {:else}
          <AccessReason action={limitsAction} align="end" />
        {/if}
      </span>
    {/if}
  {/if}
</div>

{#if notice && !editing}
  <p class="okbar" role="status" data-testid="limits-notice">{notice}</p>
{/if}

{#if editing && settings}
  <section class="editor" aria-label="Edit the limits" data-testid="limits-editor">
    <div class="bar" class:transient={target === 'transient'}>
      <label class="target">
        <span>Write changes to</span>
        <select bind:value={target} data-testid="limits-target" aria-describedby="limits-target-note">
          <option value="persistent">persistent</option>
          <option value="transient">transient</option>
        </select>
      </label>
      <span class="targetnote" id="limits-target-note" data-testid="limits-target-note">{targetNote(target)}</span>
      <span class="grow"></span>
      {#if edits.keys.length > 0}
        <span class="pending" role="status" data-testid="limits-pending">
          <strong>{changes.length}</strong> pending {changes.length === 1 ? 'change' : 'changes'}
          {#if errorCount > 0}<span class="bad">{errorCount} invalid</span>{/if}
        </span>
        <button type="button" onclick={() => edits.clear()}>Discard all</button>
      {/if}
      <button type="button" onclick={stopEdit} data-testid="limits-cancel">Close editor</button>
      <AccessReason action={limitsAction} suffix="editor" align="end" />
      <button
        type="button"
        class="primary"
        disabled={editorGate.disabled || changes.length === 0 || errorCount > 0 || explicit === null}
        aria-describedby={editorGate.describedby}
        title={editorGate.reason}
        onclick={openReview}
        data-testid="limits-review"
      >
        Review and apply&hellip;
      </button>
    </div>
    {#if explicitError}
      <p class="bad pad" role="alert">{explicitError} Staged changes are compared with what is set now, so editing needs it.</p>
    {/if}

    <div class="rows" role="group" aria-label="Limits">
      {#each rows as r (r.key)}
        {@const edit = edits.edits[r.key]}
        {@const ch = changeByKey.get(r.key)}
        {@const err = result.errors[r.key]}
        {@const kind = controlFor(r.entry)}
        {@const text = textOf(r)}
        {@const hint = valueHint(r.entry, text)}
        {@const reset = resetState(r.key, target, persistent, transient)}
        <div class="row" class:pending-row={edit !== undefined} data-testid="limit-row" data-key={r.key}>
          <div class="name">
            <span class="label">{r.label}</span>
            <Hint text={r.help} label="About {r.label}" />
            <code class="key" title={r.key}>{r.key}</code>
          </div>
          <div class="ctl">
            {#if edit?.kind === 'reset'}
              <span><code class="del">{r.value}</code> <span class="muted">&rarr; default</span></span>
            {:else if kind === 'select' && r.entry}
              <select aria-label={r.label} value={text} onchange={(e) => stageLimit(edits, r, e.currentTarget.value)} onkeydown={(e) => onKeydown(e, r)}>
                {#each selectOptions(r.entry, text) as opt (opt)}
                  <option value={opt}>{opt}</option>
                {/each}
              </select>
            {:else if kind === 'number'}
              <input
                type="number"
                step="1"
                min={r.entry?.min}
                aria-label={r.label}
                aria-invalid={err ? 'true' : undefined}
                class:invalid={err !== undefined}
                value={text}
                oninput={(e) => stageLimit(edits, r, e.currentTarget.value)}
                onkeydown={(e) => onKeydown(e, r)}
              />
            {:else}
              <input
                type="text"
                aria-label={r.label}
                aria-invalid={err ? 'true' : undefined}
                class:invalid={err !== undefined}
                value={text}
                placeholder="e.g. 80mb"
                spellcheck="false"
                autocomplete="off"
                oninput={(e) => stageLimit(edits, r, e.currentTarget.value)}
                onkeydown={(e) => onKeydown(e, r)}
              />
            {/if}
            <span class="sub">
              {#if err}
                <span class="bad" role="alert">{err}</span>
              {:else if ch && edit?.kind === 'set'}
                <span class="muted"
                  >{#if ch.old !== null}<del>{ch.old}</del> &rarr;{/if} <ins>{ch.new}</ins> ({kindLabel[ch.kind]}){hint ? ` ${hint}` : ''}</span
                >
              {:else if hint}
                <span class="muted">{hint}</span>
              {:else}
                <span class="muted">{typeHint(r.entry)}</span>
              {/if}
            </span>
          </div>
          <div class="state">
            {#if edit}
              <span class="tag edited">{ch ? kindLabel[ch.kind] : 'staged'}</span>
            {:else}
              <span class="tag {r.source}" data-testid="limit-source">{r.source}</span>
            {/if}
          </div>
          <div class="acts">
            {#if edit}
              <button type="button" onclick={() => edits.discard(r.key)} aria-label="Undo staged change of {r.label}">Undo</button>
            {:else if reset.kind === 'enabled'}
              <button type="button" onclick={() => edits.reset(r.key)} aria-label="Reset {r.label} to its default in the {target} settings">Reset</button>
            {:else if reset.kind === 'disabled'}
              <button type="button" disabled title={reset.reason} aria-label="Reset {r.label} ({reset.reason})">Reset</button>
            {/if}
          </div>
        </div>
      {/each}
    </div>
  </section>
{/if}

{#if why}
  <p class="why" role="status" data-testid="reloc-why">{why}</p>
{/if}

{#if reviewOpen}
  <SettingsReview
    scope="cluster"
    entity={clusterName}
    {changes}
    {target}
    {persistent}
    {transient}
    {applying}
    error={applyError}
    onconfirm={() => void doApply()}
    oncancel={() => (reviewOpen = false)}
  />
{/if}

<style>
  .strip {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 14px;
    padding: 6px 16px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
    font-size: 12.5px;
  }
  .head {
    font-weight: 600;
    text-transform: uppercase;
    font-size: 11px;
    letter-spacing: 0.04em;
    color: var(--text-muted);
  }
  .item {
    display: inline-flex;
    gap: 5px;
    align-items: baseline;
    cursor: help;
  }
  .k {
    color: var(--text-muted);
  }
  .v {
    font-family: var(--mono);
    font-size: 12px;
  }
  .item.changed .v {
    color: var(--accent);
  }
  .src {
    font-size: 11px;
    color: var(--text-muted);
    border: 1px solid var(--border);
    border-radius: 3px;
    padding: 0 4px;
  }
  .item.blocking .v {
    color: var(--warn-text);
    text-decoration: underline wavy;
    text-underline-offset: 3px;
  }
  .muted {
    color: var(--text-muted);
  }
  .grow {
    flex: 1;
  }
  .all {
    font-size: 12.5px;
    margin-right: 8px;
  }
  .editwrap {
    display: inline-flex;
    align-items: center;
  }
  .editwrap button {
    padding: 2px 10px;
    font-size: 12.5px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .why {
    margin: 0;
    padding: 6px 16px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-bottom: 1px solid var(--warn);
    color: var(--text);
    font-size: 13px;
  }
  .okbar {
    margin: 0;
    padding: 6px 16px;
    background: color-mix(in srgb, var(--ok) 12%, var(--surface));
    border-bottom: 1px solid var(--ok);
    font-size: 13px;
  }
  .editor {
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    padding: 8px 16px;
    border-bottom: 1px solid var(--row-border);
  }
  .bar.transient {
    background: color-mix(in srgb, var(--warn-text) 8%, var(--surface));
  }
  .target {
    display: inline-flex;
    gap: 8px;
    align-items: center;
  }
  .targetnote {
    color: var(--text-muted);
    font-size: 12.5px;
    max-width: 70ch;
  }
  .bar.transient .targetnote {
    color: var(--warn-text);
  }
  .pending {
    font-size: 13px;
  }
  .bad {
    color: var(--error);
  }
  .pad {
    margin: 0;
    padding: 6px 16px;
  }
  .rows {
    display: flex;
    flex-direction: column;
    max-width: 1100px;
    max-height: min(58vh, 560px);
    overflow-y: auto;
  }
  .row {
    display: grid;
    grid-template-columns: minmax(440px, 1.3fr) minmax(220px, 1fr) 100px 80px;
    gap: 4px 14px;
    align-items: start;
    padding: 7px 16px;
    border-bottom: 1px solid var(--row-border);
  }
  .row:last-child {
    border-bottom: none;
  }
  .row.pending-row {
    background: color-mix(in srgb, var(--accent) 7%, var(--surface));
  }
  .name {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0 4px;
    min-width: 0;
  }
  .label {
    font-weight: 600;
  }
  .key {
    flex-basis: 100%;
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .ctl {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }
  .ctl input,
  .ctl select {
    max-width: 240px;
  }
  .ctl input.invalid {
    border-color: var(--error);
  }
  .sub {
    font-size: 12px;
    min-height: 1.2em;
  }
  .del {
    text-decoration: line-through;
    color: var(--error);
  }
  ins {
    text-decoration: none;
    font-weight: 600;
    color: var(--ok-text);
  }
  del {
    color: var(--error);
  }
  .state {
    padding-top: 3px;
  }
  .tag {
    font-size: 11px;
    border: 1px solid var(--border);
    border-radius: 9px;
    padding: 0 7px;
    color: var(--text-muted);
  }
  .tag.persistent {
    border-color: var(--accent);
    color: var(--accent);
  }
  .tag.transient {
    border-color: var(--warn-text);
    color: var(--warn-text);
  }
  .tag.edited {
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 15%, var(--surface));
    color: var(--text);
  }
  .acts {
    text-align: right;
  }
  @media (max-width: 980px) {
    .row {
      grid-template-columns: 1fr;
    }
    .acts {
      text-align: left;
    }
  }
</style>
