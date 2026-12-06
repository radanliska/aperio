<script lang="ts">
  // The before and after diff of an edit: pretty-printed JSON, removed lines marked "-", added "+",
  // unchanged blocks of more than 6 lines folded behind a button.
  import type { DiffPart } from '../lib/jsonDiff';

  const TEXT = {
    label: 'Changes to the document',
    fold: (n: number) => `Show ${n} unchanged ${n === 1 ? 'line' : 'lines'}`,
    unfold: (n: number) => `Hide ${n} unchanged ${n === 1 ? 'line' : 'lines'}`,
    removed: 'Removed:',
    added: 'Added:',
  };

  let { parts }: { parts: DiffPart[] } = $props();
  let open = $state<Record<number, boolean>>({});
</script>

<!-- The scrollable region takes a tab stop so the keyboard can scroll it. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="diff" role="group" aria-label={TEXT.label} tabindex="0" data-testid="doc-diff">
  {#each parts as part, i (i)}
    {#if part.type === 'line'}
      <div class="line {part.line.kind}" data-kind={part.line.kind}>
        <span class="mark" aria-hidden="true">{part.line.kind === 'add' ? '+' : part.line.kind === 'del' ? '-' : ' '}</span>
        {#if part.line.kind !== 'same'}<span class="sr-only">{part.line.kind === 'add' ? TEXT.added : TEXT.removed}</span>{/if}<code>{part.line.text}</code>
      </div>
    {:else}
      <button type="button" class="fold" aria-expanded={open[i] === true} onclick={() => (open[i] = !open[i])} data-testid="doc-diff-fold">
        {open[i] ? TEXT.unfold(part.lines.length) : TEXT.fold(part.lines.length)}
      </button>
      {#if open[i]}
        {#each part.lines as l, j (j)}
          <div class="line same"><span class="mark" aria-hidden="true">&nbsp;</span><code>{l.text}</code></div>
        {/each}
      {/if}
    {/if}
  {/each}
</div>

<style>
  .diff {
    max-height: 40vh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface-2);
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .diff:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -1px;
  }
  .line {
    display: flex;
    gap: 8px;
    padding: 0 8px;
    white-space: pre;
    min-width: max-content;
  }
  .mark {
    width: 1ch;
    flex: none;
    color: var(--text-muted);
  }
  .line.add {
    background: color-mix(in srgb, var(--ok) 20%, var(--surface));
  }
  .line.del {
    background: color-mix(in srgb, var(--error) 18%, var(--surface));
  }
  .line.add .mark,
  .line.del .mark {
    color: var(--text);
    font-weight: 700;
  }
  code {
    font: inherit;
  }
  .fold {
    display: block;
    width: 100%;
    border: 0;
    border-top: 1px dashed var(--border);
    border-bottom: 1px dashed var(--border);
    border-radius: 0;
    background: var(--surface);
    color: var(--text-muted);
    font-family: var(--font);
    font-size: 12px;
    padding: 2px 8px;
    text-align: left;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    margin: -1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
</style>
