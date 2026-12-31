<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { PlannedMove } from '../api-types/PlannedMove';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatInt } from '../lib/format';
  import { MOVE_SIZE_UNKNOWN_HELP, moveSizeText, plannedStatsLine, type PanelTarget } from '../lib/relocating';
  import { PlannedSource, relocatingViewFor } from '../lib/relocating.svelte';
  import {
    PlannedEstimator,
    plannedEtaHint,
    plannedFacts,
    recoveryLimits,
    type PlannedEta,
  } from '../lib/plannedEstimate';
  import { needLines } from '../lib/access';
  import { settingLink } from '../lib/allocadvice';
  import { TEXT as WHY, blockedByEnable, blockedItems } from '../lib/plannedReasons';
  import { PlannedReasons } from '../lib/plannedReasons.svelte';
  import Uncertainty from './AllocationUncertainty.svelte';
  import Estimate from './Estimate.svelte';
  import Hint from './Hint.svelte';
  import PlannedTargets from './PlannedTargets.svelte';
  import RelocationPanel from './RelocationPanel.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const rv = untrack(() => relocatingViewFor(ctx));
  const view = rv.planned;
  const source = new PlannedSource(
    untrack(() => ctx.apiBase),
    { sort: view.sort, dir: view.dir, q: view.q },
    undefined,
    (available) => (rv.plannedAvailable = available),
  );
  const list = source.list;
  const reasons = new PlannedReasons(untrack(() => ctx.apiBase));

  let selected = $state.raw<PanelTarget | null>(null);

  $effect(() => {
    const unregister = ctx.register(list);
    untrack(() => list.ensureRange(0, 0));
    return () => {
      unregister();
      reasons.destroy();
      source.destroy();
    };
  });

  $effect(() => {
    const ms = ctx.refreshMs;
    if (ms <= 0 || ctx.live.connection !== 'live') return;
    const id = setInterval(() => {
      if (!document.hidden) list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => {
    const q = { sort: view.sort, dir: view.dir, q: view.q };
    untrack(() => source.setQuery(q, q.q !== list.query.q ? 250 : 0));
  });

  const columns: Column[] = [
    { key: 'index', label: 'Index', sort: 'index', width: 'minmax(240px, 1.4fr)' },
    { key: 'shard', label: 'Shard', sort: 'shard', width: '90px', align: 'right' },
    { key: 'from', label: 'From', sort: 'from', width: 'minmax(180px, 1fr)' },
    { key: 'to', label: '→ To', sort: 'to', width: 'minmax(190px, 1fr)' },
    { key: 'bytes', label: 'Size (est.)', sort: 'bytes', width: '120px', align: 'right' },
    { key: 'why', label: 'Why it has not started', exempt: WHY.columnExempt, width: 'minmax(520px, 3fr)' },
  ];
  // Only the planned moves on screen are explained (the server explains at most 30 per request).
  function onrange(first: number, last: number): void {
    const moves: PlannedMove[] = [];
    for (let i = first; i <= last && moves.length < 30; i++) {
      const m = list.getRow(i);
      if (m) moves.push(m);
    }
    reasons.setVisible(moves);
  }
  // A newer planned answer: explanations older than ten seconds are asked again.
  $effect(() => {
    if (source.takenAt !== null) untrack(() => reasons.refresh());
  });
  const blocked = $derived.by(() => {
    void reasons.rev;
    const { groups, explained } = blockedByEnable(reasons.visibleRows());
    return blockedItems(groups, explained);
  });
  // The biggest copies first on the first click on the size.
  const onsort = (next: SortState) => Object.assign(view, next);
  const open = (move: PlannedMove) => (selected = { kind: 'planned', move });
  const selectedReason = $derived(selected?.kind === 'planned' ? (reasons.rowOf(selected.move) ?? null) : null);

  // The time until the planned moves are done: a range from the recovery limits, replaced by the speed
  // measured over the running recoveries, narrowing as successive estimates agree. History is per visit.
  const estimator = new PlannedEstimator();
  let eta = $state.raw<PlannedEta>(estimator.eta);
  let now = $state(Date.now());
  $effect(() => {
    // One sample per answer (`takenAt` is assigned last): the totals, the sources, and the active
    // recoveries of the same refresh.
    const taken = source.takenAt;
    if (taken === null || source.available !== true) return;
    untrack(() => {
      const active = source.active;
      if (active && source.activeAt !== null) estimator.pushActive(source.activeAt, active.bytes_recovered, active.relocating + active.other > 0, active.bytes_to_copy);
      const t = Date.now();
      eta = estimator.update(
        t,
        plannedFacts({
          total_moves: source.totalMoves,
          moves_bytes_total: source.movesBytesTotal,
          moves_unknown_size: source.movesUnknown,
          source_nodes: source.sourceNodes,
        }),
        active ? { count: active.relocating + active.other, bytesRemaining: active.bytes_remaining } : null,
        recoveryLimits(rv.settings),
      );
      now = t;
    });
  });
  // The remaining time runs down between refreshes.
  $effect(() => {
    if (eta.kind !== 'estimate') return;
    const id = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(id);
  });
  const etaRange = $derived.by(() => {
    void eta;
    return estimator.range(now);
  });
  const etaHint = $derived(
    plannedEtaHint(eta, estimator.pace.samples) +
      (source.active === null && source.takenAt !== null
        ? ' The running recoveries are not visible to this account (it needs the privilege to read recoveries), so they are not counted.'
        : ''),
  );
  const etaNote = $derived(eta.kind === 'estimate' ? eta.notes.join('; ') : eta.kind === 'nothing' ? '' : eta.text);

  const stats = $derived(
    plannedStatsLine(source.stats, source.totalMoves, {
      bytesTotal: source.movesBytesTotal,
      unknown: source.movesUnknown,
      truncated: source.truncated,
    }),
  );
  const asOf = $derived(source.takenAt === null ? '' : new Date(source.takenAt).toLocaleTimeString([], { hour12: false }));
  const countText = $derived(
    list.matched === null ? ' ' : `${formatInt(list.matched)}${list.matched !== list.total ? ` of ${formatInt(list.total)}` : ''} planned moves`,
  );
</script>

<div class="body">
  <div class="main">
    <p class="note" role="note" data-testid="planned-note">
      <b>Internal API.</b> Planned moves come from Elasticsearch's internal desired-balance API
      (<code>_internal/desired_balance</code>), which has no stability guarantee; the list may disappear or change with an
      Elasticsearch upgrade.
    </p>

    {#if source.available === false}
      <section class="unavailable" role="status" data-testid="planned-unavailable">
        <h2>Planned moves are not available</h2>
        <p>{source.reason ?? 'Elasticsearch did not answer in a shape this version of aperio understands.'}</p>
        <p class="muted">
          The Active tab does not depend on it. This is expected on an Elasticsearch version that does not have the API, for an
          account without monitoring privileges, or when the answer changed.
        </p>
        <button type="button" onclick={() => void ctx.refreshNow()}>Try again</button>
      </section>
    {:else}
      <div class="toolbar">
        <div class="stats" data-testid="planned-stats" role="status" aria-live="polite">
          {#if source.available === null}
            <span class="muted"><Loading text="Loading…" /></span>
          {:else}
            {#each stats as s (s.label)}
              <span class="stat {s.tone}" data-testid="planned-stat"
                ><b>{s.value}</b> {s.label}{#if s.note}<span class="note-inline muted">({s.note})</span>{/if}<Hint text={s.help} label="About {s.label}" /></span
              >
            {/each}
            <span class="stat" data-testid="planned-eta" data-eta={eta.kind}
              >time to balance
              {#if eta.kind === 'nothing'}
                <b class="eta-text">nothing planned</b>
              {:else if eta.kind === 'blocked'}
                <b class="eta-text blocked">nothing will move</b>
              {:else}
                <b class="eta-text"><Estimate range={etaRange} hint={false} /></b>
              {/if}<Hint text={etaHint} label="About the time to balance" /></span
            >
          {/if}
        </div>
        <label class="search">
          <span class="sr">Filter planned moves</span>
          <input
            type="search"
            placeholder={filterPlaceholder('planned')}
            bind:value={view.q}
            autocomplete="off"
            spellcheck="false"
            data-testid="planned-filter"
          />
        </label>
        <Hint text={filterHint('planned')} label={FILTER_HINT_LABEL} />
        <button type="button" onclick={() => void ctx.refreshNow()}>Refresh</button>
        <span class="count" data-testid="planned-count">{countText}<Hint text={WHY.columnHint} label="About why a move has not started" align="end" /></span>
        {#if asOf}<span class="asof" title="Elasticsearch is asked at most every 5 seconds">as of {asOf}</span>{/if}
      </div>

      {#if eta.kind === 'blocked' || (eta.kind === 'pending' && etaNote) || (eta.kind === 'estimate' && etaNote)}
        <div class="etanote" role="status" data-testid="planned-eta-note" class:blocked={eta.kind === 'blocked'}>{etaNote}</div>
      {/if}

      {#if source.truncated}
        <div class="trunc" role="status" data-testid="planned-truncated">
          The master plans {formatInt(source.totalMoves)} moves; the list shows a sample of the first 5,000. The size
          estimate and the per-node summary cover all of them.
        </div>
      {/if}

      {#each blocked as item (item.line)}
        <div class="blocked" role="status" data-testid="planned-blocked"><strong>{item.line}</strong> {item.help}</div>
      {/each}
      {#if reasons.denied}
        <div class="blocked denied" role="alert" data-testid="planned-reasons-denied">
          {WHY.denied}
          {#each needLines('relocations.reasons') as line (line)}<span class="line">{line}</span>{/each}
        </div>
      {:else if reasons.failed > 0}
        <div class="muted-note" role="status" data-testid="planned-reasons-failed">{WHY.failedNote.replace('{n}', String(reasons.failed))}</div>
      {/if}

      <PlannedTargets nodes={source.targetNodes} more={source.targetMore} />

      <VirtualTable
        {list}
        tableId="relocating.planned"
        {columns}
        sort={view.sort}
        dir={view.dir}
        {onsort}
        label="Planned shard moves"
        minWidth={1260}
        {onrange}
        emptyText={view.q.trim() ? 'No planned move matches the filter.' : 'The master plans no further moves: every shard is where it should be.'}
      >
        {#snippet cell(row: PlannedMove, col: Column)}
          {#if col.key === 'index'}
            <button
              type="button"
              class="link mono idx"
              title="{row.index}: details"
              aria-label="Details of {row.index} shard {row.shard}"
              aria-pressed={selected?.kind === 'planned' && selected.move.index === row.index && selected.move.shard === row.shard}
              onclick={() => open(row)}>{row.index}</button
            >
          {:else if col.key === 'shard'}
            <span class="mono">{row.shard}</span>
            {#if row.primary !== null}
              <span class="pr" class:primary={row.primary} title={row.primary ? 'primary' : 'replica'}>{row.primary ? 'P' : 'R'}</span>
            {/if}
          {:else if col.key === 'from'}
            {#if row.from}<span class="mono" title={row.from}><EntityLink cluster={ctx.id} kind="node" name={row.from} /></span>{:else}<span class="muted">{EM_DASH}</span>{/if}
          {:else if col.key === 'to'}
            <span class="arrow" aria-hidden="true">&rarr;</span>
            {#if row.to}<span class="mono" title={row.to}><EntityLink cluster={ctx.id} kind="node" name={row.to} /></span>{:else}<span class="muted">{EM_DASH}</span>{/if}
          {:else if col.key === 'bytes'}
            <span class="mono size" class:unknown={row.bytes === null} title={row.bytes === null ? MOVE_SIZE_UNKNOWN_HELP : 'Estimated size of this copy (last snapshot)'}
              >{moveSizeText(row.bytes)}</span
            >
          {:else if col.key === 'why'}
            {@const v = reasons.view(row)}
            {#if v.state === 'loading'}
              <span class="muted" data-testid="planned-why" data-state="loading">&hellip;</span>
            {:else if v.state === 'reason' && v.finding}
              {@const link = settingLink(ctx.id, v.finding, row.index)}
              <span class="why" data-testid="planned-why" data-state="reason" data-code={v.finding.code}>
                <Uncertainty level={v.finding.uncertainty} />
                <button type="button" class="link why-text" title="{v.text}: open the move for the details" onclick={() => open(row)}>{v.text}</button>
                {#if v.finding.setting}
                  {#if link}<a class="mono set" href={link} title="Open {v.finding.setting}" data-testid="planned-why-setting">{v.finding.setting}</a>{:else}<code class="set">{v.finding.setting}</code>{/if}
                {/if}
              </span>
            {:else}
              <span class="muted why-text" title={v.text} data-testid="planned-why" data-state={v.state}>{v.text}</span>
            {/if}
          {/if}
        {/snippet}
      </VirtualTable>
    {/if}
  </div>

  {#if selected}
    <RelocationPanel {ctx} target={selected} reason={selectedReason} onclose={() => (selected = null)} />
  {/if}
</div>

<style>
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .note {
    margin: 0;
    padding: 7px 16px;
    background: color-mix(in srgb, var(--g-initializing) 10%, var(--surface));
    border-bottom: 1px solid var(--g-initializing);
    font-size: 13px;
  }
  code,
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .stats {
    display: flex;
    gap: 6px 18px;
    flex-wrap: wrap;
    align-items: baseline;
  }
  .note-inline {
    margin-left: 4px;
    font-size: 12px;
  }
  .size {
    font-variant-numeric: tabular-nums;
  }
  .size.unknown {
    color: var(--text-muted);
  }
  .stat b {
    font-variant-numeric: tabular-nums;
    font-size: 15px;
  }
  .eta-text {
    font-weight: 600;
  }
  .eta-text.blocked {
    color: var(--error);
  }
  .etanote {
    padding: 4px 16px;
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .etanote.blocked {
    color: var(--error);
  }
  .stat.warn b {
    color: var(--warn-text);
  }
  .stat.crit b {
    color: var(--error);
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
  .asof,
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .trunc {
    padding: 6px 16px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-top: 1px solid var(--warn);
    border-bottom: 1px solid var(--warn);
  }
  .unavailable {
    padding: 24px 16px;
    max-width: 80ch;
    display: flex;
    flex-direction: column;
    gap: 8px;
    align-items: flex-start;
  }
  .unavailable h2 {
    margin: 0;
    font-size: 16px;
  }
  .unavailable p {
    margin: 0;
  }
  .idx {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
    text-decoration: none;
    color: var(--text);
  }
  .idx:hover,
  .idx[aria-pressed='true'] {
    color: var(--accent);
    text-decoration: underline;
  }
  .arrow {
    color: var(--g-relocating);
    font-weight: 700;
    margin-right: 6px;
  }
  .pr {
    display: inline-block;
    margin-left: 6px;
    width: 18px;
    text-align: center;
    border: 1px solid var(--border);
    border-radius: 3px;
    font-size: 11px;
    color: var(--text-muted);
  }
  .pr.primary {
    border-color: var(--g-started);
    color: var(--g-started);
    font-weight: 700;
  }
  .blocked {
    padding: 6px 16px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-top: 1px solid var(--warn);
    border-bottom: 1px solid var(--warn);
    font-size: 13px;
  }
  .blocked .line {
    display: block;
  }
  .muted-note {
    padding: 4px 16px;
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .why {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    width: 100%;
  }
  .why-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 0 1 auto;
    min-width: 0;
    text-align: left;
    text-decoration: none;
    color: var(--text);
  }
  .why-text:hover {
    text-decoration: underline;
  }
  .set {
    flex: 1 1 0;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
    font-size: 12px;
    color: var(--text-muted);
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
