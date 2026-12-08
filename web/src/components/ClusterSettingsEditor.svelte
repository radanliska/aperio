<script lang="ts">
  import Loading from './Loading.svelte';
  import { tick, untrack } from 'svelte';
  import { access } from '../lib/access.svelte';
  import { formatInt } from '../lib/format';
  import {
    computeChanges,
    toPayload,
    validateKey,
    type ClusterTarget,
    type SettingValue,
    type SettingsEdits,
  } from '../lib/settingsedit.svelte';
  import {
    buildClusterRows,
    controlFor,
    editText,
    filterRows,
    selectOptions,
    toListItems,
    typeHint,
    validateValue,
    valueHint,
    type ClusterRow,
    type CompiledCatalog,
    type ListItem,
  } from '../lib/settingscat';
  import AccessReason from './AccessReason.svelte';
  import ErrorView from './ErrorView.svelte';
  import SettingsReview from './SettingsReview.svelte';
  import VList from './VList.svelte';

  interface Props {
    /** Cluster name (dialog title). */
    entity: string;
    persistent: Record<string, unknown>;
    transient: Record<string, unknown>;
    /** Defaults of every setting not set explicitly; null while loading. */
    defaults: Record<string, unknown> | null;
    defaultsError: unknown;
    /** Dynamic settings known per Elasticsearch version; null while loading or when unavailable. */
    catalog: CompiledCatalog | null;
    catalogError: unknown;
    /** The staged edits; owned by the parent so it can tell whether a reload is safe. */
    edits: SettingsEdits;
    /** Sends the PUT to the target and reloads; throws the ApiError. */
    apply: (target: ClusterTarget, payload: Record<string, SettingValue>) => Promise<void>;
    /** Text the filter starts with (the `?q=` of the route: the Allocation screen links a setting by its key). */
    initialSearch?: string;
  }

  let { entity, persistent, transient, defaults, defaultsError, catalog, catalogError, edits, apply, initialSearch = '' }: Props = $props();

  /** A known refusal of cluster settings changes greys every control that stages or applies one. */
  const gate = $derived(access.gate('settings.write'));

  let search = $state(untrack(() => initialSearch));
  let onlyOverridden = $state(false);
  let showNonDynamic = $state(false);
  let tryAnyway = $state(false);
  let target = $state<ClusterTarget>('persistent');
  let collapsed = $state<ReadonlySet<string>>(new Set());
  let addOpen = $state(false);
  let addKey = $state('');
  let addValue = $state('');
  let addError = $state('');
  let reviewOpen = $state(false);
  let applying = $state(false);
  let applyError = $state<unknown>(null);
  let notice = $state('');

  const ROW_H = 60;
  /** At phone width a row has three lines of cells (key, value, source and actions), see the CSS. */
  const ROW_H_NARROW = 118;
  const GROUP_H = 32;
  let narrow = $state(false);
  $effect(() => {
    const mq = window.matchMedia('(max-width: 480px)');
    narrow = mq.matches;
    const on = (e: MediaQueryListEvent) => (narrow = e.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  });

  // A key that exists only because an edit was staged (an added setting) still needs a row.
  const baseKeys = $derived(new Set([...Object.keys(defaults ?? {}), ...Object.keys(persistent), ...Object.keys(transient)]));
  const extraSig = $derived(edits.keys.filter((k) => !baseKeys.has(k)).sort().join('\n'));
  const extraKeys = $derived(extraSig === '' ? [] : extraSig.split('\n'));

  const allRows = $derived(buildClusterRows({ persistent, transient, defaults, catalog, extraKeys }));
  const rowByKey = $derived(new Map(allRows.map((r) => [r.key, r])));
  const staged = $derived(new Set(edits.keys));
  const visible = $derived(filterRows(allRows, { search, onlyOverridden, showNonDynamic }, staged));
  const searching = $derived(search.trim() !== '' || onlyOverridden);
  const items = $derived(toListItems(visible, collapsed, searching));
  const dynamicCount = $derived(allRows.filter((r) => r.dynamic).length);
  const nonDynamicCount = $derived(allRows.length - dynamicCount);

  const explicitTarget = $derived(target === 'persistent' ? persistent : transient);
  const result = $derived(
    computeChanges(explicitTarget, edits.edits, (key, text) => validateValue(rowByKey.get(key)?.entry ?? catalog?.lookup(key) ?? null, text)),
  );
  const changes = $derived(result.changes);
  const errorCount = $derived(Object.keys(result.errors).length);
  const changeByKey = $derived(new Map(changes.map((c) => [c.key, c])));
  const unverified = $derived(changes.filter((c) => c.kind !== 'reset' && rowByKey.get(c.key)?.dynamic === false).map((c) => c.key));

  const itemHeight = (it: ListItem): number => (it.kind === 'group' ? GROUP_H : narrow ? ROW_H_NARROW : ROW_H);

  function baseText(r: ClusterRow): string {
    return editText(r.entry, r.raw, r.value);
  }

  /** Stages the text typed or chosen for a row; the original text drops the edit again. */
  function stage(r: ClusterRow, text: string) {
    notice = '';
    if (text === baseText(r)) {
      edits.discard(r.key);
      return;
    }
    edits.setText(r.key, text, r.entry?.type === 'list' || Array.isArray(r.raw));
  }

  function toggleGroup(name: string) {
    const next = new Set(collapsed);
    if (!next.delete(name)) next.add(name);
    collapsed = next;
  }

  function collapseAll(on: boolean) {
    collapsed = on ? new Set(visible.map((r) => r.group)) : new Set();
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
    const entry = catalog?.lookup(key) ?? null;
    edits.setText(key, addValue, entry?.type === 'list');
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
    const to = target;
    try {
      await apply(to, toPayload(changes));
      edits.clear();
      reviewOpen = false;
      notice = `Applied ${sent} ${sent === 1 ? 'change' : 'changes'} to the ${to} settings; Elasticsearch acknowledged.`;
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

  async function focusAdd() {
    addOpen = !addOpen;
    if (addOpen) {
      await tick();
      document.getElementById('cs-add-key')?.focus();
    }
  }

  function onKeydown(e: KeyboardEvent, r: ClusterRow) {
    if (e.key === 'Escape' && edits.has(r.key)) {
      e.preventDefault();
      edits.discard(r.key);
    }
  }

  const total = $derived(allRows.length);
  // An edit of a value that is not set explicitly in the target is an override of the default.
  const kindLabel = { add: 'set', modify: 'changed', reset: 'reset' } as const;
</script>

<div class="editor">
  <div class="toolbar">
    <label class="search">
      <span class="sr">Search settings</span>
      <input
        type="search"
        placeholder="Search keys, values and descriptions"
        bind:value={search}
        autocomplete="off"
        spellcheck="false"
        data-testid="cs-search"
      />
    </label>
    <label class="check">
      <input type="checkbox" bind:checked={onlyOverridden} data-testid="cs-only-overridden" />
      Only overridden
    </label>
    <label class="check" title="Settings that cannot be changed on a running cluster (they live in elasticsearch.yml) or that the catalog does not know">
      <input type="checkbox" bind:checked={showNonDynamic} data-testid="cs-show-nondynamic" />
      Show non-dynamic settings{defaults ? ` (${formatInt(nonDynamicCount)})` : ''}
    </label>
    {#if showNonDynamic}
      <label
        class="check"
        title="Allow staging a value for a setting that is not known to be dynamic. Elasticsearch refuses non-dynamic settings and shows its reason."
      >
        <input type="checkbox" bind:checked={tryAnyway} data-testid="cs-try-anyway" />
        Try to edit anyway
      </label>
    {/if}
    <button
      type="button"
      disabled={gate.disabled}
      aria-describedby={gate.describedby}
      title={gate.reason}
      onclick={() => void focusAdd()}
      aria-expanded={addOpen}>Add setting</button
    >
    <AccessReason action="settings.write" />
    <span class="grow"></span>
    <button type="button" onclick={() => collapseAll(true)} disabled={searching}>Collapse all</button>
    <button type="button" onclick={() => collapseAll(false)} disabled={searching}>Expand all</button>
    <span class="count" role="status" data-testid="cs-count">{formatInt(visible.length)} of {formatInt(total)} shown</span>
  </div>

  {#if defaults === null && !defaultsError}
    <div class="muted bar"><Loading text="Loading all settings…" /></div>
  {/if}
  {#if defaultsError}
    <ErrorView error={defaultsError} compact />
  {/if}
  {#if catalogError}
    <p class="bad bar" role="alert" data-testid="cs-catalog-error">
      The catalog of dynamic settings could not be loaded, so every setting that is not set explicitly counts as not
      dynamic. Use "Show non-dynamic settings" and "Try to edit anyway" to edit them.
    </p>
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
        id="cs-add-key"
        type="text"
        aria-label="Setting name"
        placeholder="cluster.routing.allocation.enable"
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

  <div class="actionbar" class:transient={target === 'transient'} data-testid="action-bar">
    <label class="target">
      <span>Write changes to</span>
      <select bind:value={target} data-testid="cs-target" aria-describedby="cs-target-note">
        <option value="persistent">persistent</option>
        <option value="transient">transient</option>
      </select>
    </label>
    <span class="targetnote" id="cs-target-note" data-testid="cs-target-note">
      {#if target === 'persistent'}
        Persistent settings survive a full cluster restart.
      {:else}
        Elastic no longer recommends transient settings: they can clear unexpectedly and take precedence over persistent
        values, which can mask them.
      {/if}
    </span>
    <span class="grow"></span>
    {#if edits.keys.length > 0}
      <span class="pending" role="status" data-testid="pending-bar">
        <strong>{changes.length}</strong>
        pending {changes.length === 1 ? 'change' : 'changes'}
        {#if errorCount > 0}<span class="bad">{errorCount} invalid</span>{/if}
      </span>
      <button type="button" onclick={() => edits.clear()}>Discard all</button>
    {/if}
    <button
      type="button"
      class="primary"
      disabled={gate.disabled || changes.length === 0 || errorCount > 0}
      aria-describedby={gate.describedby}
      title={gate.reason}
      onclick={openReview}
      data-testid="cs-review"
    >
      Review and apply&hellip;
    </button>
  </div>
  {#if notice}
    <div class="okbar" role="status" data-testid="cs-notice">{notice}</div>
  {/if}

  <div class="head grid" role="presentation">
    <div>Setting</div>
    <div>Value</div>
    <div>Source</div>
    <div class="right">Actions</div>
  </div>

  {#if items.length === 0}
    <p class="empty">
      {#if defaults === null}
        &hellip;
      {:else if searching}
        No setting matches the filters.
      {:else if !showNonDynamic && dynamicCount === 0}
        No dynamic setting is known for this cluster. Tick "Show non-dynamic settings" to see all of them.
      {:else}
        No settings.
      {/if}
    </p>
  {:else}
    <VList {items} {itemHeight} label="Cluster settings" resetKey={`${search}|${onlyOverridden}|${showNonDynamic}`}>
      {#snippet row(it: ListItem)}
        {#if it.kind === 'group'}
          <div class="group">
            <button
              type="button"
              class="gbtn"
              aria-expanded={!it.collapsed}
              disabled={searching}
              onclick={() => toggleGroup(it.name)}
              data-testid="cs-group"
            >
              <span class="chev" aria-hidden="true">{it.collapsed ? '▸' : '▾'}</span>
              <code>{it.name}</code>
              <span class="muted">{it.count} {it.count === 1 ? 'setting' : 'settings'}{it.overridden > 0 ? `, ${it.overridden} overridden` : ''}</span>
            </button>
          </div>
        {:else}
          {@const r = it.row}
          {@const edit = edits.edits[r.key]}
          {@const ch = changeByKey.get(r.key)}
          {@const err = result.errors[r.key]}
          {@const editable = r.dynamic || tryAnyway}
          {@const kind = r.dynamic ? controlFor(r.entry) : 'text'}
          {@const text = edit?.kind === 'set' ? edit.text : baseText(r)}
          {@const hint = r.dynamic ? valueHint(r.entry, text) : null}
          {@const docUrl = r.entry && catalog ? catalog.docUrl(r.entry) : null}
          {@const inTarget = Object.hasOwn(explicitTarget, r.key)}
          <div
            class="grid line"
            class:pending-row={edit !== undefined}
            class:inactive={!r.dynamic}
            data-testid="cs-row"
            data-key={r.key}
            data-dynamic={r.dynamic}
          >
            <div class="keycell">
              <div class="key" title={r.key}><code>{r.key}</code></div>
              <div class="desc">
                {#if r.entry}
                  <span class="dtext" title={r.entry.desc}>{r.entry.desc}</span>
                  {#if docUrl}<a href={docUrl} target="_blank" rel="noopener noreferrer" aria-label="Documentation of {r.key}">docs &#8599;</a>{/if}
                {:else if !r.dynamic}
                  <span class="dtext">Not dynamic, or not in the catalog.</span>
                {:else}
                  <span class="dtext">Set explicitly; not in the catalog.</span>
                {/if}
              </div>
            </div>
            <div class="val">
              {#if edit?.kind === 'reset'}
                <span><code class="del">{r.value}</code> <span class="muted">&rarr; default</span></span>
              {:else if !editable}
                <code class="ro" title={r.value}>{r.value === '' ? '(empty)' : r.value}</code>
              {:else if kind === 'switch'}
                <label class="switch">
                  <input
                    type="checkbox"
                    role="switch"
                    checked={text === 'true'}
                    disabled={gate.disabled}
                    aria-describedby={gate.describedby}
                    aria-label="{r.key}"
                    onchange={(e) => stage(r, e.currentTarget.checked ? 'true' : 'false')}
                    onkeydown={(e) => onKeydown(e, r)}
                  />
                  <span>{text === 'true' ? 'true' : 'false'}</span>
                </label>
              {:else if kind === 'select' && r.entry}
                <select
                  aria-label="{r.key}"
                  value={text}
                  disabled={gate.disabled}
                  aria-describedby={gate.describedby}
                  onchange={(e) => stage(r, e.currentTarget.value)}
                  onkeydown={(e) => onKeydown(e, r)}
                >
                  {#each selectOptions(r.entry, text) as opt (opt)}
                    <option value={opt}>{opt}</option>
                  {/each}
                </select>
              {:else}
                <input
                  type="text"
                  inputmode={kind === 'number' ? 'decimal' : 'text'}
                  aria-label="{r.key}"
                  aria-invalid={err ? 'true' : undefined}
                  class:invalid={err !== undefined}
                  value={text}
                  disabled={gate.disabled}
                  aria-describedby={gate.describedby}
                  placeholder={r.value === '' ? '(empty)' : ''}
                  spellcheck="false"
                  autocomplete="off"
                  oninput={(e) => stage(r, e.currentTarget.value)}
                  onkeydown={(e) => onKeydown(e, r)}
                />
              {/if}
              <div class="sub">
                {#if err}
                  <span class="bad" role="alert">{err}</span>
                {:else if ch && edit?.kind === 'set'}
                  <span class="muted">
                    {#if ch.old !== null}<del>{ch.old}</del> &rarr;{/if}
                    <ins>{ch.new}</ins>
                    ({kindLabel[ch.kind]}{r.dynamic ? '' : ', not known to be dynamic'}){hint ? ` ${hint}` : ''}
                  </span>
                {:else if editable && hint}
                  <span class="muted">{hint}</span>
                {:else if editable}
                  <span class="muted">{typeHint(r.dynamic ? r.entry : null)}</span>
                {/if}
              </div>
            </div>
            <div class="src">
              {#if edit}
                <span class="tag edited" data-testid="cs-edit-tag">{ch ? kindLabel[ch.kind] : 'staged'}</span>
              {:else}
                <span class="tag {r.source}" data-testid="cs-source">{r.source}</span>
                {#if r.source === 'transient' && r.persistent !== undefined}
                  <span class="muted small" title="The transient value takes precedence">masks persistent {r.persistent}</span>
                {/if}
              {/if}
              {#if !r.dynamic}<span class="muted small">not dynamic</span>{/if}
            </div>
            <div class="acts">
              {#if edit}
                <button type="button" onclick={() => edits.discard(r.key)} aria-label="Undo staged change of {r.key}">Undo</button>
              {:else if inTarget}
                <button
                  type="button"
                  disabled={gate.disabled}
                  aria-describedby={gate.describedby}
                  title={gate.reason}
                  onclick={() => edits.reset(r.key)}
                  aria-label="Reset {r.key} to its default in the {target} settings">Reset</button
                >
              {:else if r.source !== 'default'}
                <button
                  type="button"
                  disabled
                  title="The value is set in the {r.source} settings: switch the target to {r.source} to reset it"
                  aria-label="Reset {r.key} (switch the target to {r.source})">Reset</button
                >
              {/if}
            </div>
          </div>
        {/if}
      {/snippet}
    </VList>
  {/if}
</div>

{#if reviewOpen}
  <SettingsReview
    scope="cluster"
    {entity}
    {changes}
    {target}
    {persistent}
    {transient}
    {unverified}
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
    gap: 8px 14px;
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
  .grow {
    flex: 1;
  }
  .count {
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .muted {
    color: var(--text-muted);
  }
  .bad {
    color: var(--error);
  }
  .bar {
    margin: 0;
    padding: 4px 16px;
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
  .actionbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    padding: 6px 16px;
    background: var(--surface-2);
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }
  .actionbar.transient {
    background: color-mix(in srgb, var(--warn-text) 12%, var(--surface));
    border-color: var(--warn-text);
  }
  .target {
    display: inline-flex;
    gap: 6px;
    align-items: center;
    font-weight: 600;
  }
  .targetnote {
    color: var(--text-muted);
    max-width: 62ch;
  }
  .actionbar.transient .targetnote {
    color: var(--warn-text);
  }
  .pending {
    display: inline-flex;
    gap: 8px;
    align-items: center;
  }
  .okbar {
    padding: 6px 16px;
    background: color-mix(in srgb, var(--ok) 14%, var(--surface));
    border-bottom: 1px solid var(--ok);
  }
  .grid {
    display: grid;
    grid-template-columns: minmax(250px, 1.3fr) minmax(230px, 1.4fr) 150px 96px;
    align-items: center;
    column-gap: 12px;
    padding: 0 16px;
  }
  @media (max-width: 760px) {
    /* No fixed minimums: the table shrinks to the window instead of widening the page. */
    .grid {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1.2fr) 78px 60px;
      column-gap: 6px;
      padding: 0 8px;
    }
  }
  @media (max-width: 480px) {
    /* A row becomes three lines: the key (the whole width, so it is readable), the value, then the
       source with the actions. The column header would not line up with that, and every cell
       carries its own label. */
    .head {
      display: none;
    }
    .line.grid {
      grid-template-columns: minmax(0, 1fr) auto;
      grid-template-areas:
        'key key'
        'val val'
        'src acts';
      align-items: start;
      row-gap: 4px;
      padding-top: 4px;
      padding-bottom: 4px;
    }
    .line .keycell {
      grid-area: key;
    }
    .line .val {
      grid-area: val;
    }
    .line .src {
      grid-area: src;
      flex-direction: row;
      flex-wrap: wrap;
      align-items: center;
      gap: 4px 6px;
    }
    .line .acts {
      grid-area: acts;
      align-self: start;
    }
  }
  .head {
    height: 30px;
    background: var(--surface-2);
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
  .group {
    height: 100%;
    display: flex;
    align-items: center;
    padding: 0 12px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
  }
  .gbtn {
    display: inline-flex;
    gap: 8px;
    align-items: baseline;
    border: none;
    background: none;
    padding: 2px 4px;
    cursor: pointer;
    color: var(--text);
  }
  .gbtn:disabled {
    cursor: default;
  }
  .chev {
    width: 1em;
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
  .line.inactive {
    opacity: 0.6;
  }
  .keycell,
  .val {
    min-width: 0;
  }
  .key {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
  }
  .desc {
    display: flex;
    gap: 6px;
    color: var(--text-muted);
    font-size: 12px;
  }
  .dtext {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .desc a {
    flex: none;
    white-space: nowrap;
  }
  code {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .ro {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .val input[type='text'],
  .val select {
    width: 100%;
    font-family: var(--mono);
    font-size: 12.5px;
    padding: 2px 6px;
  }
  .val input.invalid {
    border-color: var(--error);
  }
  .switch {
    display: inline-flex;
    gap: 8px;
    align-items: center;
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .sub {
    min-height: 16px;
    font-size: 11.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  del {
    color: var(--error);
  }
  ins {
    color: var(--ok-text);
    text-decoration: none;
    font-weight: 600;
  }
  .del {
    color: var(--error);
    text-decoration: line-through;
  }
  .src {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    min-width: 0;
  }
  .small {
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
  .tag {
    font-size: 11px;
    padding: 0 7px;
    border-radius: 9px;
    border: 1px solid var(--border);
    color: var(--text-muted);
    line-height: 17px;
  }
  .tag.persistent {
    color: var(--text);
  }
  .tag.transient {
    border-color: var(--warn-text);
    color: var(--warn-text);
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
