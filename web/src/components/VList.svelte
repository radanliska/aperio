<script lang="ts" generics="T">
  import type { Snippet } from 'svelte';
  import { untrack } from 'svelte';

  interface Props {
    items: readonly T[];
    rowHeight?: number;
    /** Variable row heights (px): when given it replaces `rowHeight`. */
    itemHeight?: (item: T) => number;
    overscan?: number;
    label: string;
    row: Snippet<[T, number]>;
    /** Scrolls back to the top when this value changes (a new search). */
    resetKey?: unknown;
  }

  let { items, rowHeight = 30, itemHeight, overscan = 8, label, row, resetKey }: Props = $props();

  let scroller = $state<HTMLDivElement>();
  let top = $state(0);
  let height = $state(400);

  // Row offsets (prefix sums) for variable heights; null keeps the fixed-height arithmetic.
  const offsets = $derived.by(() => {
    if (!itemHeight) return null;
    const o = new Float64Array(items.length + 1);
    for (let i = 0; i < items.length; i++) o[i + 1] = o[i]! + itemHeight(items[i] as T);
    return o;
  });
  /** Index of the first row that ends below `y`. */
  function indexAt(y: number): number {
    const o = offsets;
    if (!o) return Math.floor(y / rowHeight);
    let lo = 0;
    let hi = items.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (o[mid + 1]! <= y) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }
  const offsetOf = (i: number): number => (offsets ? offsets[i]! : i * rowHeight);
  const heightOf = (i: number): number => (offsets ? offsets[i + 1]! - offsets[i]! : rowHeight);
  const totalHeight = $derived(offsets ? offsets[items.length]! : items.length * rowHeight);

  const start = $derived(Math.max(0, indexAt(top) - overscan));
  const end = $derived(Math.min(items.length, indexAt(top + height) + 1 + overscan));
  const slice = $derived(items.slice(start, end));

  $effect(() => {
    void resetKey;
    untrack(() => scroller?.scrollTo({ top: 0 }));
  });
</script>

<div
  class="vlist"
  bind:this={scroller}
  bind:clientHeight={height}
  onscroll={() => (top = scroller?.scrollTop ?? 0)}
  role="list"
  aria-label={label}
  tabindex="-1"
>
  <div class="space" style:height="{totalHeight}px">
    {#each slice as item, i (start + i)}
      <div class="item" role="listitem" style:height="{heightOf(start + i)}px" style:transform="translateY({offsetOf(start + i)}px)">
        {@render row(item, start + i)}
      </div>
    {/each}
  </div>
</div>

<style>
  .vlist {
    flex: 1;
    min-height: 120px;
    overflow: auto;
    position: relative;
  }
  .space {
    position: relative;
    min-width: 100%;
  }
  .item {
    position: absolute;
    top: 0;
    left: 0;
    right: 0;
  }
</style>
