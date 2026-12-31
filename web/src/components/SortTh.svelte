<script lang="ts">
  // The one sortable column header of the UI, for tables made of <table> elements: a <th scope="col">
  // with a button (Enter and Space work as on any button), `aria-sort`, and an arrow. Numbers, sizes, durations, percents and dates start
  // descending, text and versions ascending. A column that cannot be sorted passes `exempt` with the reason; the
  // header then carries `data-sort-exempt` so the smoke test knows it is deliberate.
  import type { Snippet } from 'svelte';
  import { ariaSortOf, isNumericKind, nextSortState, type SortDir, type SortKind, type SortState } from '../lib/sorting';

  interface Props {
    label: string;
    /** The sort key sent to the server (or used by `sortRows`). */
    key?: string;
    sort?: string;
    dir?: SortDir;
    kind?: SortKind;
    onsort?: (next: SortState) => void;
    /** Why this column cannot be sorted (action columns and the like). Makes the header not sortable. */
    exempt?: string;
    class?: string;
    /** A tooltip for the whole header cell. */
    title?: string;
    /** Extra content after the button, for example a hint. */
    children?: Snippet;
  }

  let { label, key = '', sort = '', dir = 'asc', kind = 'text', onsort, exempt, class: extra = '', title, children }: Props = $props();

  const current = $derived({ sort, dir });
</script>

{#if exempt}
  <th scope="col" class="{isNumericKind(kind) ? 'num' : ''} {extra}" data-col={key || label} data-sort-exempt={exempt} {title}>{label}{@render children?.()}</th>
{:else}
  <th scope="col" class="{isNumericKind(kind) ? 'num' : ''} {extra}" data-col={key || label} aria-sort={ariaSortOf(current, key)} {title}>
    <button type="button" class="sortbtn" data-sort-key={key} onclick={() => onsort?.(nextSortState(current, key, kind))}>
      {label}<span class="arrow" aria-hidden="true" data-dir={sort === key ? dir : undefined}></span>
    </button>
    {@render children?.()}
  </th>
{/if}

<style>
  th.num {
    text-align: right;
  }
  .sortbtn {
    all: unset;
    cursor: pointer;
    font-weight: inherit;
    text-transform: inherit;
    letter-spacing: inherit;
    padding: 2px 0;
  }
  .sortbtn:hover {
    color: var(--text);
  }
  .sortbtn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: 2px;
  }
  /* The arrow is drawn by CSS, so it is not part of the text of the header (copying it, or a test reading it). */
  .arrow {
    color: var(--accent);
    font-size: 10px;
  }
  .arrow[data-dir='asc']::after {
    content: ' \25B2';
  }
  .arrow[data-dir='desc']::after {
    content: ' \25BC';
  }
</style>
