<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import Hint from './Hint.svelte';
  import type { OpsFinding } from '../api-types/OpsFinding';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { findingSentence, FINDING_SOURCES, mergeSources, NO_FINDINGS, severityLabel, sourcesToLoad, unavailableText } from '../lib/opsinsight';
  import { clusterHash } from '../lib/route';
  import HotspotsPanel from './HotspotsPanel.svelte';
  import HotThreadsPanel from './HotThreadsPanel.svelte';
  import IndexingPressurePanel from './IndexingPressurePanel.svelte';
  import MasterQueuePanel from './MasterQueuePanel.svelte';
  import RatesPanel from './RatesPanel.svelte';
  import TasksPanel from './TasksPanel.svelte';
  import ThreadPoolsPanel from './ThreadPoolsPanel.svelte';

  const TEXT = {
    nav: 'Performance sections',
    pools: 'Thread pools',
    tasks: 'Running tasks',
    queue: 'Master queue',
    pressure: 'Indexing pressure',
    threads: 'Hot threads',
    rates: 'Rates',
    hotspots: 'Hot spots',
    findings: 'Findings',
    unavailableHint: (names: string) => `These sources could not be read, so their findings are missing from this strip: ${names}. The account may lack permission, or Elasticsearch did not answer.`,
    unavailableLabel: 'About unavailable sources',
  };

  type Sub = 'pools' | 'tasks' | 'queue' | 'pressure' | 'threads' | 'rates' | 'hotspots';

  let { ctx, arg, sub }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();

  const section = $derived<Sub>(arg === 'tasks' ? 'tasks' : arg === 'queue' ? 'queue' : arg === 'pressure' ? 'pressure' : arg === 'threads' ? 'threads' : arg === 'rates' ? 'rates' : arg === 'hotspots' ? 'hotspots' : 'pools');
  const apiBase = untrack(() => ctx.apiBase);

  /** Section id to the findings source its panel reports (sections without findings are absent). */
  const PANEL_SOURCE: Partial<Record<Sub, string>> = { pools: 'pools', tasks: 'tasks', pressure: 'pressure', hotspots: 'hotspots' };

  let bySource = $state.raw<Record<string, OpsFinding[]>>({});
  let failed = $state.raw<string[]>([]);
  let tasksOpened = $state(false);
  let tasksAuto = $state(false);
  const last: Record<string, number> = {};
  const controllers = new Map<string, AbortController>();
  const findings = $derived(mergeSources(bySource));
  const failedLabels = $derived(FINDING_SOURCES.filter((s) => failed.includes(s.id)).map((s) => s.label));

  /** A panel loaded its own data: keep its findings and count that as this source's refresh. */
  function report(source: string, list: OpsFinding[]): void {
    last[source] = Date.now();
    bySource = { ...bySource, [source]: list };
    if (failed.includes(source)) failed = failed.filter((id) => id !== source);
  }

  /** One small request per source that no panel is refreshing; a failing source is skipped, never fatal. */
  async function loadSource(id: string): Promise<void> {
    const src = FINDING_SOURCES.find((s) => s.id === id);
    if (!src) return;
    controllers.get(id)?.abort();
    const mine = new AbortController();
    controllers.set(id, mine);
    last[id] = Date.now();
    try {
      const r = await api.get<{ findings: OpsFinding[] }>(`${apiBase}/${src.path}`, src.query, mine.signal);
      if (controllers.get(id) !== mine) return;
      bySource = { ...bySource, [id]: r.findings };
      if (failed.includes(id)) failed = failed.filter((x) => x !== id);
    } catch {
      if (mine.signal.aborted || controllers.get(id) !== mine) return;
      if (!failed.includes(id)) failed = [...failed, id];
    }
  }

  function loadStrip(): void {
    const todo = sourcesToLoad({ active: PANEL_SOURCE[section] ?? '', tasksOpened, auto: tasksAuto, last, now: Date.now(), minGapMs: 2000 });
    for (const s of todo) void loadSource(s.id);
  }

  $effect(() => {
    if (section === 'tasks') tasksOpened = true;
  });
  // On entry, on a section change and when a heavy source becomes allowed.
  $effect(() => {
    void section;
    void tasksOpened;
    void tasksAuto;
    untrack(loadStrip);
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), loadStrip, 2000));
  onDestroy(() => {
    for (const c of controllers.values()) c.abort();
  });

  const links: ReadonlyArray<{ id: Sub; arg?: string; label: string }> = [
    { id: 'pools', label: TEXT.pools },
    { id: 'tasks', arg: 'tasks', label: TEXT.tasks },
    { id: 'queue', arg: 'queue', label: TEXT.queue },
    { id: 'pressure', arg: 'pressure', label: TEXT.pressure },
    { id: 'threads', arg: 'threads', label: TEXT.threads },
    { id: 'rates', arg: 'rates', label: TEXT.rates },
    { id: 'hotspots', arg: 'hotspots', label: TEXT.hotspots },
  ];
</script>

<div class="view ops" data-testid="ops-view">
  <nav class="sub" aria-label={TEXT.nav}>
    {#each links as l (l.id)}
      <a
        href={clusterHash(ctx.id, 'ops', l.arg)}
        class:active={section === l.id}
        aria-current={section === l.id ? 'page' : undefined}
        data-testid="sub-{l.id}">{l.label}</a
      >
    {/each}
  </nav>

  <!-- The band scrolls when there are many findings, so a keyboard user must be able to focus it to scroll. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <section class="strip" aria-label={TEXT.findings} tabindex="0" data-testid="ops-findings">
    {#if findings.length === 0}
      <p class="quiet">{NO_FINDINGS}</p>
    {:else}
      <ul>
        {#each findings as f, i (i)}
          <li class={f.severity}><strong>{severityLabel(f.severity)}:</strong> {findingSentence(f)}</li>
        {/each}
      </ul>
    {/if}
    {#if failedLabels.length > 0}
      <p class="unavail" data-testid="ops-findings-unavailable">{unavailableText(failed)} <Hint text={TEXT.unavailableHint(failedLabels.join(', '))} label={TEXT.unavailableLabel} /></p>
    {/if}
  </section>

  <div class="content">
    {#if section === 'tasks'}
      <TasksPanel {ctx} {apiBase} bind:auto={tasksAuto} onfindings={(l) => report('tasks', l)} />
    {:else if section === 'queue'}
      <MasterQueuePanel {ctx} {apiBase} />
    {:else if section === 'pressure'}
      <IndexingPressurePanel {ctx} {apiBase} onfindings={(l) => report('pressure', l)} />
    {:else if section === 'rates'}
      <RatesPanel {ctx} {apiBase} {sub} />
    {:else if section === 'hotspots'}
      <HotspotsPanel {ctx} {apiBase} {sub} onfindings={(l) => report('hotspots', l)} />
    {:else if section === 'threads'}
      <HotThreadsPanel {apiBase} initialNode={sub ?? ''} />
    {:else}
      <ThreadPoolsPanel {ctx} {apiBase} {sub} onfindings={(l) => report('pools', l)} />
    {/if}
  </div>
</div>

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .sub {
    display: flex;
    gap: 4px;
    padding: 6px 16px 0;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    flex-wrap: wrap;
  }
  .sub a {
    padding: 5px 14px;
    border: 1px solid transparent;
    border-bottom: none;
    border-radius: 6px 6px 0 0;
    color: var(--text-muted);
    text-decoration: none;
    margin-bottom: -1px;
  }
  .sub a:hover {
    color: var(--text);
  }
  .sub a.active {
    color: var(--text);
    font-weight: 600;
    background: var(--bg);
    border-color: var(--border);
    border-bottom: 1px solid var(--bg);
  }
  .sub a:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  /* Many findings must not push the panel below the fold: the strip scrolls inside its own band. */
  .strip:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .strip {
    padding: 6px 16px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    max-height: 30vh;
    overflow-y: auto;
    flex: none;
  }
  .strip p,
  .strip ul {
    margin: 0;
  }
  .strip ul {
    list-style: none;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .unavail {
    margin-top: 3px !important;
    color: var(--text-muted);
    font-size: 13px;
  }
  .quiet {
    color: var(--text-muted);
  }
  .strip li {
    padding: 3px 10px;
    border-left: 4px solid var(--border);
    border-radius: 3px;
    overflow-wrap: anywhere;
  }
  .strip li.crit {
    border-left-color: var(--error);
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
  }
  .strip li.warn {
    border-left-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  .strip li.info {
    border-left-color: var(--accent);
  }
  .content {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: auto;
  }

  /* Shared by the panels of this screen. */
  :global(.ops .toolbar) {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  :global(.ops .toolbar label) {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--text-muted);
  }
  :global(.ops .grow) {
    margin-left: auto;
    color: var(--text-muted);
  }
  :global(.ops .note) {
    margin: 0;
    padding: 4px 16px;
    color: var(--text-muted);
    font-size: 13px;
  }
  :global(.ops .state) {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  :global(.ops .notice),
  :global(.ops .problem) {
    padding: 6px 16px;
    display: flex;
    gap: 12px;
    align-items: center;
    overflow-wrap: anywhere;
  }
  :global(.ops .notice) {
    background: color-mix(in srgb, var(--ok) 14%, var(--surface));
    border-top: 1px solid var(--ok);
    border-bottom: 1px solid var(--ok);
  }
  :global(.ops .problem) {
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
    border-top: 1px solid var(--error);
    border-bottom: 1px solid var(--error);
  }
  :global(.ops .scroll) {
    /* The scroll box is the containing block of the visually hidden texts in its cells, so they are clipped with the table. */
    position: relative;
    overflow-x: auto;
    background: var(--surface);
    border-top: 1px solid var(--border);
  }
  :global(.ops table) {
    width: 100%;
    border-collapse: collapse;
    min-width: 720px;
  }
  :global(.ops th),
  :global(.ops td) {
    text-align: left;
    padding: 5px 12px;
    border-bottom: 1px solid var(--row-border);
    vertical-align: middle;
  }
  :global(.ops th) {
    font-weight: 600;
    color: var(--text-muted);
    font-size: 13px;
    background: var(--surface-2);
    white-space: nowrap;
  }
  :global(.ops td.num),
  :global(.ops th.num) {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  :global(.ops .mono) {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  :global(.ops .sortbtn) {
    all: unset;
    cursor: pointer;
    font-weight: 600;
  }
  :global(.ops .sortbtn:focus-visible),
  :global(.ops .linkbtn:focus-visible),
  :global(.ops .chip:focus-visible),
  :global(.ops a:focus-visible) {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  :global(.ops .linkbtn) {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  :global(.ops .warn-v) {
    color: var(--warn-text);
    font-weight: 600;
  }
  :global(.ops .crit-v) {
    color: var(--error);
    font-weight: 700;
  }
  :global(.ops .sr) {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  :global(.ops .pager) {
    display: flex;
    gap: 10px;
    align-items: center;
    padding: 6px 16px;
  }
  :global(.ops .perpage) {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
    color: var(--text-muted);
  }
  :global(.ops .acts) {
    display: inline-flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  :global(.ops .mini) {
    padding: 0 8px;
    font-size: 12px;
    line-height: 20px;
  }
  :global(.ops .mini.danger) {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  @media (max-width: 700px) {
    :global(.ops .toolbar),
    :global(.ops .pager),
    :global(.ops .note) {
      padding-left: 8px;
      padding-right: 8px;
    }
  }
</style>
