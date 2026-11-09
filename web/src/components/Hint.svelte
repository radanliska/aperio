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
  let button = $state<HTMLButtonElement>();
  let bubble = $state<HTMLElement>();
  /** Viewport position of the bubble (it is `position: fixed`, so no clipping box of a dialog or table can cut it). */
  let pos = $state<{ top: number; left: number } | null>(null);

  const MARGIN = 8;

  /** Puts the bubble under the "?" (above it when there is no room), lined up per `align`, and inside the window. */
  function place() {
    if (!button || !bubble) return;
    const r = button.getBoundingClientRect();
    const b = bubble.getBoundingClientRect();
    const vw = document.documentElement.clientWidth;
    const vh = window.innerHeight;
    const wanted = align === 'end' ? r.right - b.width : r.left;
    const left = Math.max(MARGIN, Math.min(wanted, vw - b.width - MARGIN));
    let top = r.bottom + 6;
    if (top + b.height > vh - MARGIN && r.top - 6 - b.height >= MARGIN) top = r.top - 6 - b.height;
    pos = { top, left };
  }

  $effect(() => {
    if (!(shown || pinned) || !bubble) {
      pos = null;
      return;
    }
    place();
    // A fixed bubble does not follow its "?" by itself: place it again when something scrolls or the window changes.
    window.addEventListener('scroll', place, true);
    window.addEventListener('resize', place);
    return () => {
      window.removeEventListener('scroll', place, true);
      window.removeEventListener('resize', place);
    };
  });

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
    bind:this={button}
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
    <span
      {id}
      bind:this={bubble}
      class="bubble"
      class:placed={pos !== null}
      style:top={pos ? `${pos.top}px` : undefined}
      style:left={pos ? `${pos.left}px` : undefined}
      role="tooltip"
      data-testid="hint-text">{text}</span
    >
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
    position: fixed;
    z-index: 1000;
    top: 0;
    left: 0;
    visibility: hidden;
    width: max-content;
    max-width: min(320px, calc(100vw - 16px));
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
  .bubble.placed {
    visibility: visible;
  }
</style>
