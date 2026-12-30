<script lang="ts">
  import { createVirtualizer } from '@tanstack/svelte-virtual';
  import { untrack } from 'svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { linkHref, openLink } from '../lib/eventlinks';
  import {
    ALL_KINDS,
    EVENT_CAP,
    EVENT_KINDS,
    countByKind,
    filterEntries,
    type EventEntry,
    type Segment,
  } from '../lib/events-model';
  import { formatDateTime } from '../lib/format';
  import { loadEventKinds, saveEventKinds } from '../lib/prefs';

  let { ctx }: { ctx: ClusterContext } = $props();

  const ROW = 32;
  const live = untrack(() => ctx.live);

  let enabled = $state<string[]>(loadEventKinds(ALL_KINDS));
  let text = $state('');
  let scroller = $state<HTMLDivElement>();

  // While this tab is shown nothing counts as unseen.
  $effect(() => {
    live.setViewing(true);
    return () => live.setViewing(false);
  });

  const enabledSet = $derived(new Set(enabled));
  const visible = $derived(filterEntries(live.entries, enabledSet, text));
  const total = $derived(live.entries.length);
  const filtered = $derived(enabled.length < ALL_KINDS.length || text.trim() !== '');

  const counts = $derived(countByKind(live.entries, text));

  function toggleKind(id: string) {
    enabled = enabled.includes(id) ? enabled.filter((g) => g !== id) : [...enabled, id];
    saveEventKinds(enabled);
  }

  const virtualizer = createVirtualizer<HTMLDivElement, HTMLDivElement>({
    count: 0,
    getScrollElement: () => scroller ?? null,
    estimateSize: () => ROW,
    overscan: 10,
  });
  const items = $derived($virtualizer.getVirtualItems());
  const totalSize = $derived($virtualizer.getTotalSize());

  $effect(() => {
    const n = visible.length;
    void scroller;
    untrack(() => $virtualizer.setOptions({ count: n }));
  });

  // New entries arrive at the top. When the user has scrolled down, keep what they look at in place.
  let topSeq: number | null = null;
  $effect(() => {
    const list = visible;
    untrack(() => {
      const first = list[0]?.seq ?? null;
      if (scroller && topSeq !== null && first !== null && first !== topSeq && scroller.scrollTop > 0) {
        const at = list.findIndex((e) => e.seq === topSeq);
        if (at > 0) scroller.scrollTop += at * ROW;
      }
      topSeq = first;
    });
  });

  const timeFmt = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });
  const timeOf = (ms: number) => timeFmt.format(new Date(ms));

  /** Deleted indices and departed nodes are gone: nothing to open. */
  const linkable = (e: EventEntry, s: Segment) =>
    s.link !== undefined && e.kind !== 'index_deleted' && e.kind !== 'node_left';

  const offHint = $derived(
    ctx.refreshMs === 0 ? 'Live updates are off because the refresh interval is Off. Choose an interval to receive events.' : '',
  );
  const empty = $derived(visible.length === 0);
</script>

<div class="events">
  <div class="toolbar">
    <div class="chips" role="group" aria-label="Filter by event kind">
      {#each EVENT_KINDS as k (k.id)}
        <button type="button" class="chip" data-kind={k.id} aria-pressed={enabledSet.has(k.id)} onclick={() => toggleKind(k.id)}>
          {k.label} <span class="n" data-testid="events-kind-count">{(counts[k.id] ?? 0).toLocaleString('en-US')}</span>
        </button>
      {/each}
    </div>
    <label class="search">
      <span class="sr">Filter events by text</span>
      <input type="search" placeholder="Filter events (index, node, text)" bind:value={text} autocomplete="off" spellcheck="false" />
    </label>
    {#if filtered}
      <button
        type="button"
        class="link"
        onclick={() => {
          text = '';
          enabled = [...ALL_KINDS];
          saveEventKinds(enabled);
        }}>Reset filters</button
      >
    {/if}
    <span class="count" data-testid="events-count">
      {filtered ? `${visible.length.toLocaleString('en-US')} of ${total.toLocaleString('en-US')}` : total.toLocaleString('en-US')}
      {total === 1 ? 'event' : 'events'}{total >= EVENT_CAP ? ` (newest ${EVENT_CAP.toLocaleString('en-US')} kept)` : ''}
    </span>
    <button
      type="button"
      class="pause"
      class:paused={live.paused}
      aria-label={live.paused ? (live.pending > 0 ? `Resume (${live.pending} new)` : 'Resume') : 'Pause'}
      onclick={() => (live.paused ? live.resume() : live.pause())}
    >
      {live.paused ? 'Resume' : 'Pause'}{#if live.paused && live.pending > 0}
        <span class="new" data-testid="events-pending">{live.pending > 999 ? '999+' : live.pending} new</span>{/if}
    </button>
    <button type="button" onclick={() => live.clear()} disabled={total === 0 && live.pending === 0}>Clear</button>
  </div>

  {#if live.paused}
    <p class="banner" role="status">
      Paused. New events are held back{live.pending > 0 ? ` (${live.pending.toLocaleString('en-US')} waiting)` : ''}.
      <button type="button" class="link" onclick={() => live.resume()}>Resume</button>
    </p>
  {/if}

  <div class="list-wrap">
    <div class="scroller" bind:this={scroller}>
      <div class="inner" role="list" aria-label="Cluster events" style:height="{totalSize}px">
        {#each items as item (visible[item.index]?.seq ?? `i${item.index}`)}
          {@const e = visible[item.index]}
          {#if e}
            <div
              class="row {e.severity}"
              class:marker={e.group === 'system'}
              role="listitem"
              data-kind={e.kind}
              style:height="{ROW}px"
              style:transform="translateY({item.start}px)"
            >
              <span class="time" title={e.version > 0 ? `${formatDateTime(e.takenAt)} (snapshot ${e.version})` : formatDateTime(e.takenAt)}>{timeOf(e.takenAt)}</span>
              <span class="kind"><span class="sev" aria-hidden="true"></span>{e.label}</span>
              <span class="msg" title={e.text}
                >{#each e.segments as s, i (i)}{#if s.link && linkable(e, s)}<a
                      class="name"
                      href={linkHref(ctx.id, s.link)}
                      onclick={(ev) => {
                        if (ev.button === 0 && !ev.ctrlKey && !ev.metaKey && !ev.shiftKey && s.link) {
                          ev.preventDefault();
                          openLink(ctx, s.link, s.t);
                        }
                      }}>{s.t}</a
                    >{:else if s.link}<span class="name gone">{s.t}</span>{:else}{s.t}{/if}{/each}</span
              >
            </div>
          {/if}
        {/each}
      </div>
    </div>

    {#if empty}
      <div class="empty" role="status">
        {#if total > 0}
          <p>No events match the filter.</p>
        {:else if offHint}
          <p>{offHint}</p>
        {:else}
          <p>No changes seen yet.</p>
          <p class="sub">
            Indices and nodes that appear or disappear, health and master changes, and shard moves are listed here as soon as the
            server's snapshot shows them.
          </p>
        {/if}
      </div>
    {/if}
  </div>
</div>

<style>
  .events {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    --sev-good: var(--ok);
    --sev-info: #3b7dd8;
    --sev-warning: var(--warn);
    --sev-error: var(--error);
  }
  :global(:root[data-theme='dark']) .events {
    --sev-info: #74a7f0;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    max-width: 100%;
  }
  .chip .n {
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .chip {
    padding: 2px 10px;
    border-radius: 12px;
  }
  .chip[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
  .search input {
    width: 280px;
    max-width: 100%;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .pause.paused {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .new {
    margin-left: 6px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 11px;
    font-weight: 700;
  }
  .banner {
    margin: 0 16px 8px;
    padding: 4px 10px;
    border: 1px solid var(--border);
    border-left: 3px solid var(--accent);
    border-radius: 4px;
    background: var(--surface-2);
    font-size: 13px;
  }
  .list-wrap {
    flex: 1;
    min-height: 0;
    position: relative;
    display: flex;
    flex-direction: column;
    background: var(--surface);
    border-top: 1px solid var(--border);
  }
  .scroller {
    flex: 1;
    min-height: 0;
    overflow: auto;
    position: relative;
  }
  .inner {
    position: relative;
    min-width: 640px;
  }
  .row {
    position: absolute;
    top: 0;
    left: 0;
    width: 100%;
    display: grid;
    grid-template-columns: 88px 104px minmax(0, 1fr);
    align-items: center;
    border-bottom: 1px solid var(--row-border);
    border-left: 3px solid var(--sev);
    background: linear-gradient(90deg, color-mix(in srgb, var(--sev) 9%, transparent), transparent 40%);
  }
  .row.good {
    --sev: var(--sev-good);
  }
  .row.info {
    --sev: var(--sev-info);
  }
  .row.warning {
    --sev: var(--sev-warning);
  }
  .row.error {
    --sev: var(--sev-error);
  }
  .row:hover {
    background: var(--row-hover);
  }
  .time {
    padding: 0 10px;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
    font-size: 12.5px;
    white-space: nowrap;
  }
  .kind {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--text-muted);
  }
  .sev {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--sev);
    flex: none;
  }
  .msg {
    padding: 0 10px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name {
    font-family: var(--mono);
    font-size: 12.5px;
    font-weight: 600;
  }
  a.name {
    color: var(--text);
    text-decoration: underline;
    text-decoration-color: var(--border);
    text-underline-offset: 3px;
  }
  a.name:hover {
    color: var(--accent);
    text-decoration-color: var(--accent);
  }
  .marker .msg {
    font-style: italic;
  }
  .empty {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    padding-top: 48px;
    text-align: center;
    color: var(--text-muted);
    pointer-events: none;
  }
  .empty p {
    margin: 0 0 6px;
  }
  .sub {
    max-width: 520px;
    font-size: 13px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
