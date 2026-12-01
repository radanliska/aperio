<script lang="ts">
  // History (the last 50 requests) and saved requests of the REST console. Pure presentation:
  // ConsoleView owns the lists and the storage.
  import { statusClass, type ConsoleMethod } from '../lib/console';
  import type { HistoryEntry, SavedEntry } from '../lib/consolestore';
  import { MAX_NAME_LENGTH } from '../lib/consolestore';
  import { formatDateTime } from '../lib/format';
  import Hint from './Hint.svelte';

  const TEXT = {
    historyTitle: 'History',
    historyHint: 'The last 50 requests sent from this browser, newest first. Clicking one loads it into the editor; nothing is sent until you press Send. Bodies larger than 100 KB are not kept.',
    historyEmpty: 'Nothing sent yet.',
    clearAll: 'Clear all',
    clearAllLabel: 'Clear the whole history',
    removeHistory: (p: { method: string; path: string }) => `Remove ${p.method} ${p.path} from the history`,
    loadHistory: (p: { method: string; path: string }) => `Load ${p.method} ${p.path}`,
    bodyNotStored: 'body not stored',
    savedTitle: 'Saved requests',
    savedHint: 'Requests you named, kept in this browser only. Saving with a name that already exists replaces it.',
    savedEmpty: 'No saved requests.',
    saveName: 'Name for the current request',
    saveNamePlaceholder: 'Name',
    saveCurrent: 'Save current',
    removeSaved: (p: { name: string }) => `Delete the saved request ${p.name}`,
    loadSaved: (p: { name: string }) => `Load the saved request ${p.name}`,
    storageNote: 'This browser does not keep data for this page: the lists are forgotten when the page is closed.',
  };

  interface Props {
    history: readonly HistoryEntry[];
    saved: readonly SavedEntry[];
    /** Name suggested in the save box (the current method and path). */
    suggestedName: string;
    storageOk: boolean;
    onload: (entry: { method: ConsoleMethod; path: string; body: string; bodyOmitted?: boolean }) => void;
    onremovehistory: (id: string) => void;
    onclearhistory: () => void;
    onsave: (name: string) => void;
    onremovesaved: (id: string) => void;
  }

  let { history, saved, suggestedName, storageOk, onload, onremovehistory, onclearhistory, onsave, onremovesaved }: Props = $props();

  let name = $state('');

  function save() {
    const n = (name.trim() || suggestedName).trim();
    if (n === '') return;
    onsave(n);
    name = '';
  }
</script>

<div class="side">
  {#if !storageOk}
    <p class="note" role="note" data-testid="console-storage-note">{TEXT.storageNote}</p>
  {/if}

  <section aria-labelledby="console-saved-title">
    <h2 id="console-saved-title">{TEXT.savedTitle}<Hint text={TEXT.savedHint} align="end" /></h2>
    <form
      class="save"
      onsubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <input
        type="text"
        bind:value={name}
        maxlength={MAX_NAME_LENGTH}
        placeholder={suggestedName || TEXT.saveNamePlaceholder}
        aria-label={TEXT.saveName}
        autocomplete="off"
        data-testid="console-save-name"
      />
      <button type="submit" data-testid="console-save">{TEXT.saveCurrent}</button>
    </form>
    {#if saved.length === 0}
      <p class="empty">{TEXT.savedEmpty}</p>
    {:else}
      <ul data-testid="console-saved">
        {#each saved as e (e.id)}
          <li>
            <button type="button" class="item" onclick={() => onload(e)} aria-label={TEXT.loadSaved({ name: e.name })} data-testid="console-saved-item">
              <span class="name">{e.name}</span>
              <span class="req"><span class="meth">{e.method}</span> {e.path}</span>
            </button>
            <button type="button" class="x" onclick={() => onremovesaved(e.id)} aria-label={TEXT.removeSaved({ name: e.name })} data-testid="console-saved-remove">&times;</button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section aria-labelledby="console-history-title">
    <h2 id="console-history-title">
      {TEXT.historyTitle}<Hint text={TEXT.historyHint} align="end" />
      {#if history.length > 0}
        <button type="button" class="link clear" onclick={onclearhistory} aria-label={TEXT.clearAllLabel} data-testid="console-history-clear">{TEXT.clearAll}</button>
      {/if}
    </h2>
    {#if history.length === 0}
      <p class="empty">{TEXT.historyEmpty}</p>
    {:else}
      <ul data-testid="console-history">
        {#each history as e (e.id)}
          <li>
            <button
              type="button"
              class="item"
              onclick={() => onload(e)}
              aria-label={TEXT.loadHistory({ method: e.method, path: e.path })}
              data-testid="console-history-item"
            >
              <span class="req"><span class="meth">{e.method}</span> {e.path}</span>
              <span class="when">
                {formatDateTime(e.at)}
                {#if e.status !== undefined}<span class="st {statusClass(e.status)}">{e.status}</span>{/if}
                {#if e.bodyOmitted}<span class="omitted">{TEXT.bodyNotStored}</span>{/if}
              </span>
            </button>
            <button
              type="button"
              class="x"
              onclick={() => onremovehistory(e.id)}
              aria-label={TEXT.removeHistory({ method: e.method, path: e.path })}
              data-testid="console-history-remove">&times;</button
            >
          </li>
        {/each}
      </ul>
    {/if}
  </section>
</div>

<style>
  .side {
    display: flex;
    flex-direction: column;
    gap: 18px;
    min-width: 0;
  }
  h2 {
    margin: 0 0 6px;
    font-size: 13px;
    font-weight: 600;
    display: flex;
    align-items: center;
  }
  .clear {
    margin-left: auto;
    font-weight: 400;
    font-size: 12.5px;
  }
  .save {
    display: flex;
    gap: 6px;
    margin-bottom: 8px;
  }
  .save input {
    flex: 1;
    min-width: 0;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: 22rem;
    overflow: auto;
  }
  li {
    display: flex;
    gap: 4px;
    align-items: stretch;
  }
  .item {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: 4px 8px;
    text-align: left;
  }
  .name {
    font-weight: 600;
  }
  .req {
    font-family: var(--mono);
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  .meth {
    color: var(--accent);
    font-weight: 700;
  }
  .when {
    color: var(--text-muted);
    font-size: 11.5px;
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .st {
    font-weight: 700;
  }
  .st.ok {
    color: var(--ok-text);
  }
  .st.redirect,
  .st.client {
    color: var(--warn-text);
  }
  .st.server {
    color: var(--error);
  }
  .omitted {
    font-style: italic;
  }
  .x {
    padding: 0 8px;
    color: var(--text-muted);
    font-size: 16px;
    line-height: 1;
  }
  .x:hover:not(:disabled) {
    color: var(--error);
  }
  .empty,
  .note {
    margin: 0;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .note {
    padding: 6px 8px;
    border: 1px solid var(--warn);
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
    color: var(--text);
  }
</style>
