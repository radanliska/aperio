<script lang="ts">
  import { addTag } from '../lib/analysis';

  const TEXT = {
    remove: (p: { name: string }) => `Remove ${p.name}`,
    add: 'Add',
    placeholder: 'Type a name, press Enter',
  };

  /**
   * A list of names the user builds (token filters, character filters). Free text is allowed;
   * `suggestions` only feed the browser's own list. Enter or a comma adds, Backspace on an empty
   * box removes the last one.
   */
  let {
    values = $bindable(),
    label,
    suggestions = [],
    testid,
  }: { values: string[]; label: string; suggestions?: readonly string[]; testid: string } = $props();

  let draft = $state('');
  const listId = `tags-${Math.random().toString(36).slice(2, 9)}`;

  function commit() {
    values = addTag(values, draft);
    draft = '';
  }
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' || e.key === ',') {
      e.preventDefault();
      // Enter inside the box adds a name; Ctrl/Cmd+Enter keeps its meaning for the whole form.
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
        commit();
        return;
      }
      commit();
      e.stopPropagation();
    } else if (e.key === 'Backspace' && draft === '' && values.length > 0) {
      values = values.slice(0, -1);
    }
  }
</script>

<div class="tags" data-testid={testid}>
  <ul class="list" aria-label={label}>
    {#each values as name, i (name)}
      <li class="tag">
        <span class="mono">{name}</span>
        <button
          type="button"
          aria-label={TEXT.remove({ name })}
          onclick={() => (values = values.filter((_, n) => n !== i))}>×</button
        >
      </li>
    {/each}
  </ul>
  <input
    type="text"
    aria-label={label}
    placeholder={TEXT.placeholder}
    list={listId}
    autocomplete="off"
    spellcheck="false"
    bind:value={draft}
    onkeydown={onKeydown}
    onblur={commit}
    data-testid={`${testid}-input`}
  />
  <datalist id={listId}>
    {#each suggestions as s (s)}<option value={s}></option>{/each}
  </datalist>
</div>

<style>
  .tags {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    padding: 4px 6px;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface);
  }
  .tags:focus-within {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  .list {
    display: contents;
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .tag {
    display: inline-flex;
    gap: 4px;
    align-items: center;
    padding: 1px 4px 1px 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface-2);
  }
  .tag button {
    border: 0;
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
    padding: 0 4px;
    font-size: 15px;
    line-height: 1;
  }
  .tag button:hover,
  .tag button:focus-visible {
    color: var(--error);
  }
  input {
    flex: 1 1 120px;
    min-width: 0;
    border: 0;
    outline: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    padding: 3px 2px;
  }
</style>
