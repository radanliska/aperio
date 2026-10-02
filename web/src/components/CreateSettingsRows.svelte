<script lang="ts">
  // The settings of a new index as key/value rows with a control that fits the setting (switch,
  // list, number, text with a unit hint). Keys outside the list are plain text: Elasticsearch decides.
  import { tick } from 'svelte';
  import {
    INDEX_SETTING_ENTRIES,
    indexSettingEntry,
    newRow,
    type CreateForm,
    type RowProblem,
  } from '../lib/createindex';
  import { controlFor, selectOptions, typeHint, valueHint } from '../lib/settingscat';
  import Hint from './Hint.svelte';

  const TEXT = {
    legend: 'Settings',
    hint: 'Settings of the index, one per row, as flat keys such as index.refresh_interval. A key from the suggestions gets a control that fits it; any other key is accepted as text. The number of shards and replicas have their own fields above.',
    keyLabel: 'Setting name',
    valueLabel: 'Value',
    keyPlaceholder: 'index.refresh_interval',
    valuePlaceholder: 'value',
    remove: (key: string) => (key === '' ? 'Remove this row' : `Remove ${key}`),
    add: 'Add a setting',
    empty: 'No settings: Elasticsearch defaults and templates apply.',
    on: 'true',
    off: 'false',
    problems: {
      empty_key: 'Enter a setting name.',
      key_whitespace: 'The name must not contain whitespace.',
      duplicate: 'This setting is listed twice.',
      read_only: 'Elasticsearch sets this itself; it cannot be given when an index is created.',
      fields: 'Use the Shards and Replicas fields above for this setting.',
      emptyValue: 'Enter a value.',
    },
  };

  let { form = $bindable(), problems }: { form: CreateForm; problems: Map<number, RowProblem> } = $props();

  const listId = `cs-keys-${Math.random().toString(36).slice(2, 8)}`;

  function problemText(p: RowProblem | undefined): string {
    if (!p) return '';
    if (p.code === 'value') return p.text === '' ? TEXT.problems.emptyValue : p.text;
    return TEXT.problems[p.code];
  }

  /** A new key of a known type gets a value that is valid at once. */
  function onKeyInput(id: number) {
    const row = form.settings.find((r) => r.id === id);
    if (!row) return;
    const entry = indexSettingEntry(row.key);
    if (entry?.type === 'boolean' && row.value !== 'true' && row.value !== 'false') row.value = 'false';
    if (entry?.type === 'enum' && !(entry.values ?? []).includes(row.value)) row.value = entry.values?.[0] ?? '';
  }

  async function add() {
    const row = newRow();
    form.settings.push(row);
    await tick();
    document.getElementById(`cs-key-${row.id}`)?.focus();
  }
</script>

<fieldset class="settings" data-testid="create-settings">
  <legend>{TEXT.legend}<Hint text={TEXT.hint} label="About the settings" /></legend>
  <datalist id={listId}>
    {#each INDEX_SETTING_ENTRIES as e (e.key)}
      <option value={e.key}>{e.desc}</option>
    {/each}
  </datalist>
  {#if form.settings.length === 0}
    <p class="empty" data-testid="create-settings-empty">{TEXT.empty}</p>
  {/if}
  <ul>
    {#each form.settings as row (row.id)}
      {@const entry = indexSettingEntry(row.key)}
      {@const control = controlFor(entry)}
      {@const msg = problemText(problems.get(row.id))}
      {@const unit = valueHint(entry, row.value)}
      <li data-testid="create-setting-row">
        <div class="line">
          <input
            id="cs-key-{row.id}"
            type="text"
            class="mono key"
            list={listId}
            bind:value={row.key}
            oninput={() => onKeyInput(row.id)}
            placeholder={TEXT.keyPlaceholder}
            aria-label={TEXT.keyLabel}
            aria-invalid={msg !== '' || undefined}
            aria-describedby="cs-msg-{row.id}"
            autocomplete="off"
            autocapitalize="off"
            spellcheck="false"
            data-testid="create-setting-key"
          />
          {#if control === 'switch'}
            <label class="switch">
              <input
                type="checkbox"
                role="switch"
                checked={row.value === 'true'}
                onchange={(e) => (row.value = e.currentTarget.checked ? 'true' : 'false')}
                aria-label={TEXT.valueLabel}
                data-testid="create-setting-switch"
              />
              <span>{row.value === 'true' ? TEXT.on : TEXT.off}</span>
            </label>
          {:else if control === 'select' && entry}
            <select bind:value={row.value} aria-label={TEXT.valueLabel} data-testid="create-setting-select">
              {#each selectOptions(entry, row.value) as v (v)}
                <option value={v}>{v}</option>
              {/each}
            </select>
          {:else}
            <input
              type="text"
              class="mono value"
              inputmode={control === 'number' ? 'decimal' : undefined}
              bind:value={row.value}
              placeholder={TEXT.valuePlaceholder}
              aria-label={TEXT.valueLabel}
              aria-invalid={msg !== '' || undefined}
              aria-describedby="cs-msg-{row.id}"
              autocomplete="off"
              autocapitalize="off"
              spellcheck="false"
              data-testid="create-setting-value"
            />
          {/if}
          <button type="button" class="x" aria-label={TEXT.remove(row.key.trim())} onclick={() => (form.settings = form.settings.filter((r) => r.id !== row.id))} data-testid="create-setting-remove">×</button>
        </div>
        <div class="note" id="cs-msg-{row.id}">
          {#if msg}
            <span class="err" role="alert" data-testid="create-setting-error">{msg}</span>
          {:else if entry}
            <span class="muted">{entry.desc} ({typeHint(entry)}){unit ? ` ${unit}` : ''}</span>
          {/if}
        </div>
      </li>
    {/each}
  </ul>
  <button type="button" onclick={add} data-testid="create-setting-add">{TEXT.add}</button>
</fieldset>

<style>
  fieldset {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 8px 12px 12px;
    margin: 0;
    min-width: 0;
  }
  legend {
    padding: 0 6px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  ul {
    list-style: none;
    margin: 0 0 8px;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .line {
    display: flex;
    gap: 6px;
    align-items: center;
    flex-wrap: wrap;
  }
  .key {
    flex: 1 1 14rem;
    min-width: 0;
  }
  .value,
  select {
    flex: 1 1 10rem;
    min-width: 0;
  }
  .switch {
    flex: 1 1 10rem;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 13px;
  }
  .x {
    padding: 0 8px;
    font-size: 16px;
    line-height: 1.4;
  }
  .note {
    font-size: 12.5px;
    min-height: 1.2em;
  }
  .muted,
  .empty {
    color: var(--text-muted);
  }
  .empty {
    margin: 0 0 6px;
    font-size: 13px;
  }
  .err {
    color: var(--error);
  }
</style>
