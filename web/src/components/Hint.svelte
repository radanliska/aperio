<script lang="ts">
  // A small "?" next to a label or number. The text shows on hover and on keyboard focus (and on
  // a tap, because a tap focuses the button); Escape closes it. Use it for every new explanation:
  //   <Hint text="Closed indices are not counted." />
  //   <Hint text="..." label="About the health filter" />
  let {
    text,
    label = 'More information',
    align = 'start',
  }: {
    text: string;
    /** Accessible name of the button. */
    label?: string;
    /** Which edge of the "?" the bubble lines up with: it opens towards the other side. */
    align?: 'start' | 'end';
  } = $props();

  const id = `hint-${Math.random().toString(36).slice(2, 9)}`;
  let shown = $state(false);
  let pinned = $state(false);

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && (shown || pinned)) {
      shown = false;
      pinned = false;
      e.stopPropagation();
    }
  }
</script>

<span class="hint" onmouseenter={() => (shown = true)} onmouseleave={() => (shown = false)} role="presentation">
  <button
    type="button"
    class="q"
    aria-label={label}
    aria-describedby={shown || pinned ? id : undefined}
    aria-expanded={shown || pinned}
    data-testid="hint"
    onfocus={() => (shown = true)}
    onblur={() => {
      shown = false;
      pinned = false;
    }}
    onclick={() => (pinned = !pinned)}
    onkeydown={onKeydown}>?</button
  >
  {#if shown || pinned}
    <span {id} class="bubble" class:end={align === 'end'} role="tooltip" data-testid="hint-text">{text}</span>
  {/if}
</span>

<style>
  .hint {
    position: relative;
    display: inline-flex;
    vertical-align: middle;
    margin-left: 0.3em;
  }
  .q {
    width: 1.25em;
    height: 1.25em;
    padding: 0;
    border-radius: 50%;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text-muted);
    font: inherit;
    font-size: 0.75em;
    font-weight: 600;
    line-height: 1;
    cursor: help;
  }
  .q:hover,
  .q:focus-visible {
    color: var(--accent);
    border-color: var(--accent);
  }
  .q:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  .bubble {
    position: absolute;
    z-index: 50;
    top: calc(100% + 6px);
    left: 0;
    width: max-content;
    max-width: min(320px, 80vw);
    padding: 0.5rem 0.65rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 4px 14px rgba(0, 0, 0, 0.18);
    font-size: 0.8125rem;
    font-weight: 400;
    line-height: 1.4;
    text-align: left;
    white-space: normal;
  }
  .bubble.end {
    left: auto;
    right: 0;
  }
</style>
