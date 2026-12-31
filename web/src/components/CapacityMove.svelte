<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import ElapsedProgress from './ElapsedProgress.svelte';
  // "Move between tiers": which indices go to which tier, and what that does to the capacity of each
  // tier and how long the recoveries take. Nothing is moved: the server only reads statistics.
  import { onDestroy, untrack } from 'svelte';
  import type { CapacityIndex } from '../api-types/CapacityIndex';
  import type { CapacityMoveResult } from '../api-types/CapacityMoveResult';
  import type { CapacityTier } from '../api-types/CapacityTier';
  import { ApiError, api } from '../lib/api';
  import {
    TIER_NAMES,
    SIZE_UNITS,
    barWidth,
    buildMoveRequest,
    deltaClass,
    formatDelta,
    formatEta,
    formatPct,
    formatPctChange,
    formatRange,
    isWeakBasis,
    tierLabel,
    type MoveForm,
  } from '../lib/capacity';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import { clusterHash } from '../lib/route';
  import { TableSort } from '../lib/tablesort.svelte';
  import CapacityNameRow from './CapacityNameRow.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    target: 'Target tier',
    source: 'Source tier',
    choose: 'Choose…',
    any: 'Any not on target',
    names: 'Index names',
    namesPlaceholder: 'e.g. logs-2024.*',
    dataStream: 'Data stream',
    dataStreamPlaceholder: 'Backing indices of a matching stream',
    policy: 'ILM policy',
    policyPlaceholder: 'Indices managed by a matching policy',
    minAge: 'Min age (days)',
    maxAge: 'Max age (days)',
    minSize: 'Min size',
    sizeUnit: 'Unit of the minimum size',
    hidden: 'Include hidden (dot-prefixed) indices',
    params: 'Estimate parameters',
    speed: 'Recovery speed per shard (MB/s)',
    speedPlaceholder: 'automatic',
    speedHint: 'Leave empty to use the speed seen in the recoveries that run now, or else the configured limit.',
    concurrent: 'Concurrent recoveries per node',
    concurrentPlaceholder: 'cluster setting',
    forcemerge: 'Force merge factor',
    forcemergePlaceholder: '1 = none',
    forcemergeHint:
      'Size of a moved index after a force merge, as a fraction of today (0.1 to 1). A merge into one segment removes deleted documents and often shrinks an index; 0.8 means 20 % smaller. It applies to the moved data only.',
    calculate: 'Calculate',
    calculating: 'Calculating…',
    cancel: 'Cancel',
    cancelled: 'The calculation was cancelled.',
    running: 'Reading the index statistics and working out the move…',
    asOf: (t: string) => `Numbers as of ${t}`,
    formLabel: 'Move between tiers',
    cards: {
      matched: 'Indices matched',
      moving: 'Indices moving',
      shards: 'Shards moving',
      data: 'Data moving',
      already: 'Already on target',
      duration: 'Estimated duration',
    },
    primaryReplica: (p: string, r: string) => `${p} primary, ${r} replica`,
    dataSplit: (p: string, r: string) => `${p} primary, ${r} replica`,
    exact: (n: number) => `${formatInt(n)} bytes`,
    copies: (n: number) => `${formatInt(n)} ${n === 1 ? 'shard copy' : 'shard copies'}`,
    range: 'Range (half and double of the speed)',
    basisTitle: 'Where the speed comes from',
    basis: { observed: 'observed', settings: 'settings', manual: 'manual', unknown: 'unknown' } as Record<string, string>,
    weak: 'weaker estimate',
    weakTitle: 'The speed is not measured: it is the configured limit, or unknown. Treat the duration as a rough bound.',
    parallel: (n: number, speed: string) => `${formatInt(n)} recoveries in parallel at ${speed} each`,
    tiersTitle: 'Capacity per tier',
    tierCols: ['Tier', 'Nodes', 'Shared nodes', 'Disk total', 'Used before → after', 'Change', 'Used %'],
    sharedTitle: 'Nodes that carry more than one tier role count in each of those tiers.',
    overLow: 'over low watermark',
    overHigh: 'over high watermark',
    overFlood: 'over flood stage',
    overLowTitle: 'After the move the tier is above the low disk watermark of the cluster: no new shards are allocated to its nodes.',
    overHighTitle: 'After the move the tier is above the high disk watermark of the cluster: shards are moved away from its nodes.',
    overFloodTitle: 'After the move the tier is above the flood stage disk watermark of the cluster: indices with a shard on its nodes become read-only.',
    noTiers: 'No node with a tier role was found.',
    sourcesTitle: 'Where the data comes from',
    sourceOther: 'nodes without a tier role',
    noSources: 'Nothing has to move.',
    unplaceableTitle: (n: number) => `Cannot be placed (${formatInt(n)})`,
    unplaceableText:
      'Two copies of a shard never share a node, so an index needs at least as many nodes on the target tier as it has copies of each shard. These indices would stay where they are or leave replicas unassigned.',
    unplaceableRow: (copies: number, nodes: number) =>
      `${copies} copies per shard, ${nodes} target ${nodes === 1 ? 'node' : 'nodes'}`,
    unplaceableMore: (shown: number, total: number) => `Showing ${shown} of ${formatInt(total)}.`,
    topTitle: 'Biggest indices (by moving data)',
    topCols: ['Index', 'Total size', 'Primary size', 'Shards moving', 'Tier now', 'Age'],
    openIndex: (n: string) => `Open index ${n}`,
    age: (d: number | null) => (d === null ? EM_DASH : `${d < 10 ? d.toFixed(1) : Math.round(d)} d`),
    warningsTitle: 'Warnings',
    freedHint: 'Negative: the move frees this much; positive: it needs this much more.',
    barLabel: (b: string, a: string) => `Used ${b} before, ${a} after`,
  };

  let { ctx, form }: { ctx: ClusterContext; form: MoveForm } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  let result = $state<CapacityMoveResult | null>(null);
  let running = $state(false);
  let inline = $state('');
  let error = $state<unknown>(null);
  let note = $state('');
  let controller: AbortController | undefined;

  const built = $derived(buildMoveRequest(form));
  const problem = $derived(built.ok ? '' : built.problem);

  async function calculate() {
    const b = buildMoveRequest(form);
    if (!b.ok || running) return;
    controller?.abort();
    const c = new AbortController();
    controller = c;
    running = true;
    inline = '';
    error = null;
    note = '';
    try {
      const r = await api.post<CapacityMoveResult>(`${apiBase}/capacity/move`, b.request, c.signal);
      if (c.signal.aborted) return;
      result = r;
    } catch (e) {
      if (c.signal.aborted) return;
      if (e instanceof ApiError && e.kind === 'http' && e.status === 400) inline = e.message;
      else error = e;
      result = null;
    } finally {
      if (controller === c) {
        running = false;
        controller = undefined;
      }
    }
  }

  function cancel() {
    controller?.abort();
    controller = undefined;
    running = false;
    note = TEXT.cancelled;
  }

  onDestroy(() => controller?.abort());

  const TIER_ORDER = ['hot', 'warm', 'cold', 'frozen'];
  const TIER_KEYS = ['tier', 'nodes', 'shared', 'disk', 'used', 'change', 'pct'] as const;
  const TOP_KEYS = ['name', 'total', 'primary', 'moving', 'tier', 'age'] as const;
  const tierSort = new TableSort({ sort: 'tier', dir: 'asc' });
  const topSort = new TableSort({ sort: 'total', dir: 'desc' });
  const tierValue = (t: CapacityTier, k: string): number =>
    k === 'tier' ? TIER_ORDER.indexOf(t.tier) : k === 'nodes' ? t.nodes : k === 'shared' ? t.shared_nodes : k === 'disk' ? t.disk_total : k === 'used' ? t.used_after : k === 'change' ? t.delta : t.used_pct_after;
  const topValue = (i: CapacityIndex, k: string): string | number | null =>
    k === 'name' ? i.name : k === 'total' ? i.total_bytes : k === 'primary' ? i.primary_bytes : k === 'moving' ? i.shards_moving : k === 'tier' ? TIER_ORDER.indexOf(i.tier) : i.age_days;
  const asOf = $derived(result ? formatDateTime(result.taken_at) : '');
</script>

<form
  class="form"
  aria-label={TEXT.formLabel}
  data-testid="cap-move-form"
  onsubmit={(e) => {
    e.preventDefault();
    void calculate();
  }}
>
  <div class="grid2">
    <label class="field">
      <span>{TEXT.target}</span>
      <select bind:value={form.toTier} data-testid="cap-to-tier">
        <option value="">{TEXT.choose}</option>
        {#each TIER_NAMES as t (t)}<option value={t}>{tierLabel(t)}</option>{/each}
      </select>
    </label>
    <label class="field">
      <span>{TEXT.source}</span>
      <select bind:value={form.fromTier} data-testid="cap-from-tier">
        <option value="">{TEXT.any}</option>
        {#each TIER_NAMES as t (t)}<option value={t}>{tierLabel(t)}</option>{/each}
      </select>
    </label>
  </div>

  <div class="names">
    <CapacityNameRow label={TEXT.names} bind:kind={form.names.kind} bind:value={form.names.value} testid="cap-names" placeholder={TEXT.namesPlaceholder} />
    <CapacityNameRow label={TEXT.dataStream} bind:kind={form.dataStream.kind} bind:value={form.dataStream.value} testid="cap-ds" placeholder={TEXT.dataStreamPlaceholder} />
    <CapacityNameRow label={TEXT.policy} bind:kind={form.ilmPolicy.kind} bind:value={form.ilmPolicy.value} testid="cap-policy" placeholder={TEXT.policyPlaceholder} />
  </div>

  <div class="grid2">
    <label class="field">
      <span>{TEXT.minAge}</span>
      <input type="text" inputmode="decimal" bind:value={form.minAge} data-testid="cap-min-age" autocomplete="off" />
    </label>
    <label class="field">
      <span>{TEXT.maxAge}</span>
      <input type="text" inputmode="decimal" bind:value={form.maxAge} data-testid="cap-max-age" autocomplete="off" />
    </label>
    <div class="field">
      <span id="cap-min-size-label">{TEXT.minSize}</span>
      <div class="inline">
        <input type="text" inputmode="decimal" bind:value={form.minSize} aria-labelledby="cap-min-size-label" data-testid="cap-min-size" autocomplete="off" />
        <select bind:value={form.minSizeUnit} aria-label={TEXT.sizeUnit} data-testid="cap-min-size-unit">
          {#each SIZE_UNITS as u (u.value)}<option value={u.value}>{u.label}</option>{/each}
        </select>
      </div>
    </div>
  </div>

  <label class="check">
    <input type="checkbox" bind:checked={form.hidden} data-testid="cap-hidden" />
    {TEXT.hidden}
  </label>

  <details class="params" data-testid="cap-params">
    <summary>{TEXT.params}</summary>
    <div class="grid2">
      <label class="field">
        <span>{TEXT.speed} <Hint text={TEXT.speedHint} label={TEXT.speed} /></span>
        <input type="text" inputmode="decimal" bind:value={form.recoveryMBps} placeholder={TEXT.speedPlaceholder} data-testid="cap-speed" autocomplete="off" />
      </label>
      <label class="field">
        <span>{TEXT.concurrent}</span>
        <input type="text" inputmode="numeric" bind:value={form.concurrent} placeholder={TEXT.concurrentPlaceholder} data-testid="cap-concurrent" autocomplete="off" />
      </label>
      <label class="field">
        <span>{TEXT.forcemerge} <Hint text={TEXT.forcemergeHint} label={TEXT.forcemerge} /></span>
        <input type="text" inputmode="decimal" bind:value={form.forcemerge} placeholder={TEXT.forcemergePlaceholder} data-testid="cap-forcemerge" autocomplete="off" />
      </label>
    </div>
  </details>

  <div class="actions">
    <button type="submit" class="primary" disabled={running || !built.ok} data-testid="cap-calc">
      {running ? TEXT.calculating : TEXT.calculate}
    </button>
    {#if running}
      <button type="button" onclick={cancel} data-testid="cap-cancel">{TEXT.cancel}</button>
      <ElapsedProgress text={TEXT.running} label="Progress of the move estimate" />
    {:else if problem}
      <span class="muted" data-testid="cap-reason">{problem}</span>
    {:else if note}
      <span class="muted" role="status">{note}</span>
    {/if}
  </div>
  {#if inline}
    <p class="inline-error" role="alert" data-testid="cap-server-error">{inline}</p>
  {/if}
</form>

{#if error}
  <ErrorView {error} onretry={() => void calculate()} />
{/if}

{#if result}
  {@const r = result}
  <section class="result" aria-label="Result" data-testid="cap-result">
    <p class="muted asof">{TEXT.asOf(asOf)}</p>

    <div class="cards" data-testid="cap-cards">
      <div class="card" data-testid="cap-card-matched">
        <div class="k">{TEXT.cards.matched}</div>
        <div class="v">{formatInt(r.matched_indices)}</div>
      </div>
      <div class="card" data-testid="cap-card-moving">
        <div class="k">{TEXT.cards.moving}</div>
        <div class="v">{formatInt(r.moving_indices)}</div>
      </div>
      <div class="card" data-testid="cap-card-shards">
        <div class="k">{TEXT.cards.shards}</div>
        <div class="v">{formatInt(r.moving.total)}</div>
        <div class="s">{TEXT.primaryReplica(formatInt(r.moving.primary), formatInt(r.moving.replica))}</div>
      </div>
      <div class="card" data-testid="cap-card-data">
        <div class="k">{TEXT.cards.data}</div>
        <div class="v" title={TEXT.exact(r.moving.total_bytes)}>{formatBytes(r.moving.total_bytes)}</div>
        <div class="s">
          <span title={TEXT.exact(r.moving.primary_bytes)}>{formatBytes(r.moving.primary_bytes)}</span> primary,
          <span title={TEXT.exact(r.moving.replica_bytes)}>{formatBytes(r.moving.replica_bytes)}</span> replica
        </div>
      </div>
      <div class="card" data-testid="cap-card-already">
        <div class="k">{TEXT.cards.already}</div>
        <div class="v">{TEXT.copies(r.already_on_target.total)}</div>
        <div class="s" title={TEXT.exact(r.already_on_target.total_bytes)}>{formatBytes(r.already_on_target.total_bytes)}</div>
      </div>
      <div class="card wide" class:weak={isWeakBasis(r.duration.basis)} data-testid="cap-card-duration">
        <div class="k">{TEXT.cards.duration}</div>
        <div class="v" data-testid="cap-duration">{formatEta(r.duration.seconds)}</div>
        <div class="s" title={TEXT.range}>{formatRange(r.duration.seconds_low, r.duration.seconds_high)}</div>
        <div class="s">
          <span class="badge" class:warnbadge={isWeakBasis(r.duration.basis)} title={TEXT.basisTitle} data-testid="cap-basis"
            >{TEXT.basis[r.duration.basis] ?? r.duration.basis}</span
          >
          {#if isWeakBasis(r.duration.basis)}<span class="badge warnbadge" title={TEXT.weakTitle} data-testid="cap-weak">{TEXT.weak}</span>{/if}
          {#if r.duration.per_recovery_bytes_per_sec !== null}
            {TEXT.parallel(r.duration.parallel, `${formatBytes(r.duration.per_recovery_bytes_per_sec)}/s`)}
          {/if}
        </div>
        {#if r.duration.note}<div class="s">{r.duration.note}</div>{/if}
      </div>
    </div>

    <h2>{TEXT.tiersTitle}</h2>
    {#if r.tiers.length === 0}
      <p class="muted">{TEXT.noTiers}</p>
    {:else}
      <div class="wrap">
        <table data-resize-exempt="at most four columns" data-testid="cap-tier-table">
          <thead>
            <tr>
              {#each TEXT.tierCols as c, i (c)}
                <SortTh label={c} {...tierSort.col(TIER_KEYS[i]!, i > 0 && i !== 4 ? 'number' : 'text')} title={i === 2 ? TEXT.sharedTitle : i === 5 ? TEXT.freedHint : undefined} />
              {/each}
            </tr>
          </thead>
          <tbody>
            {#each tierSort.apply(r.tiers, tierValue, (t) => t.tier) as t (t.tier)}
              <tr data-testid={`cap-tier-${t.tier}`}>
                <td><strong>{tierLabel(t.tier)}</strong></td>
                <td class="num">{formatInt(t.nodes)}</td>
                <td class="num">{formatInt(t.shared_nodes)}</td>
                <td class="num" title={TEXT.exact(t.disk_total)}>{formatBytes(t.disk_total)}</td>
                <td>
                  <div class="usage">
                    <span class="num-inline" title={`${TEXT.exact(t.used_before)} → ${TEXT.exact(t.used_after)}`}
                      >{formatBytes(t.used_before)} &rarr; {formatBytes(t.used_after)}</span
                    >
                    <span class="bar" role="img" aria-label={TEXT.barLabel(formatPct(t.used_pct_before), formatPct(t.used_pct_after))}>
                      <span class="bar-before" style:width="{barWidth(t.used_before, t.disk_total)}%"></span>
                      <span class="bar-after" style:left="{barWidth(t.used_after, t.disk_total)}%"></span>
                    </span>
                  </div>
                </td>
                <td class="num delta {deltaClass(t.delta)}" title={TEXT.exact(Math.abs(t.delta))}>{formatDelta(t.delta)}</td>
                <td class="num">
                  {formatPctChange(t.used_pct_before, t.used_pct_after)}
                  {#if t.over_flood_after}
                    <span class="badge errbadge" title={TEXT.overFloodTitle} data-testid="cap-over-flood">{TEXT.overFlood}</span>
                  {:else if t.over_high_after}
                    <span class="badge errbadge" title={TEXT.overHighTitle} data-testid="cap-over-high">{TEXT.overHigh}</span>
                  {:else if t.over_low_after}
                    <span class="badge warnbadge" title={TEXT.overLowTitle} data-testid="cap-over-low">{TEXT.overLow}</span>
                  {/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}

    <h2>{TEXT.sourcesTitle}</h2>
    {#if r.sources.length === 0}
      <p class="muted">{TEXT.noSources}</p>
    {:else}
      <ul class="plain" data-testid="cap-sources">
        {#each r.sources as s (s.tier)}
          <li>
            <strong>{s.tier === 'other' ? TEXT.sourceOther : tierLabel(s.tier)}</strong>:
            {TEXT.copies(s.shards)}, <span title={TEXT.exact(s.bytes)}>{formatBytes(s.bytes)}</span>
          </li>
        {/each}
      </ul>
    {/if}

    {#if r.unplaceable_count > 0}
      <h2>{TEXT.unplaceableTitle(r.unplaceable_count)}</h2>
      <p class="muted">{TEXT.unplaceableText}</p>
      <ul class="plain" data-testid="cap-unplaceable">
        {#each r.unplaceable as u (u.index)}
          <li>
            <span class="mono"><EntityLink cluster={ctx.id} kind="index" name={u.index} /></span>
            <span class="muted">{TEXT.unplaceableRow(u.copies, u.target_nodes)}</span>
          </li>
        {/each}
      </ul>
      {#if r.unplaceable_count > r.unplaceable.length}
        <p class="muted">{TEXT.unplaceableMore(r.unplaceable.length, r.unplaceable_count)}</p>
      {/if}
    {/if}

    {#if r.top.length > 0}
      <h2>{TEXT.topTitle}</h2>
      <div class="wrap">
        <table data-resize-exempt="at most four columns" data-testid="cap-top-table">
          <thead>
            <tr>
              {#each TEXT.topCols as c, i (c)}<SortTh label={c} {...topSort.col(TOP_KEYS[i]!, i === 1 || i === 2 || i === 3 || i === 5 ? 'number' : 'text')} />{/each}
            </tr>
          </thead>
          <tbody>
            {#each topSort.apply(r.top, topValue, (i) => i.name) as i (i.name)}
              <tr>
                <td><a class="mono" href={entityHref(ctx.id, 'index', i.name)} title={TEXT.openIndex(i.name)} data-testid="cap-index-link">{i.name}</a></td>
                <td class="num" title={TEXT.exact(i.total_bytes)}>{formatBytes(i.total_bytes)}</td>
                <td class="num" title={TEXT.exact(i.primary_bytes)}>{formatBytes(i.primary_bytes)}</td>
                <td class="num">{formatInt(i.shards_moving)}</td>
                <td>{tierLabel(i.tier)}</td>
                <td class="num">{TEXT.age(i.age_days)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}

    {#if r.warnings.length > 0}
      <h2>{TEXT.warningsTitle}</h2>
      <ul class="warnings" data-testid="cap-warnings">
        {#each r.warnings as w (w)}<li>{w}</li>{/each}
      </ul>
    {/if}
  </section>
{/if}

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-width: 900px;
  }
  .grid2 {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: 10px 16px;
  }
  .names {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 13px;
  }
  .field > span {
    color: var(--text-muted);
  }
  .inline {
    display: flex;
    gap: 6px;
  }
  .inline input {
    flex: 1;
    min-width: 0;
  }
  .check {
    display: flex;
    gap: 6px;
    align-items: center;
    font-size: 13px;
  }
  .params summary {
    cursor: pointer;
    font-size: 13px;
    margin-bottom: 8px;
  }
  .actions {
    display: flex;
    gap: 10px;
    align-items: center;
    flex-wrap: wrap;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .inline-error {
    margin: 0;
    color: var(--error);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .result {
    margin-top: 16px;
  }
  .asof {
    margin: 0 0 8px;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
    gap: 10px;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    padding: 8px 12px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .card.wide {
    grid-column: span 2;
  }
  .card.weak {
    border-color: var(--warn);
  }
  .k {
    font-size: 12px;
    color: var(--text-muted);
  }
  .v {
    font-size: 20px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .s {
    font-size: 12px;
    color: var(--text-muted);
  }
  h2 {
    font-size: 15px;
    margin: 18px 0 6px;
  }
  .wrap {
    overflow-x: auto;
  }
  table {
    border-collapse: collapse;
    width: 100%;
    min-width: 720px;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 5px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  table :global(th) {
    color: var(--text-muted);
    font-weight: 600;
    font-size: 12px;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .usage {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 170px;
  }
  .num-inline {
    font-variant-numeric: tabular-nums;
  }
  .bar {
    position: relative;
    display: block;
    height: 6px;
    border-radius: 3px;
    background: var(--bar-bg);
  }
  .bar-before {
    position: absolute;
    inset: 0 auto 0 0;
    border-radius: 3px;
    background: color-mix(in srgb, var(--accent) 55%, transparent);
  }
  .bar-after {
    position: absolute;
    top: -2px;
    bottom: -2px;
    width: 2px;
    margin-left: -1px;
    background: var(--text);
  }
  .delta.frees {
    color: var(--ok-text);
  }
  .delta.needs {
    color: var(--warn-text);
  }
  .badge {
    display: inline-block;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 8px;
    font-size: 11px;
    line-height: 16px;
    margin-right: 4px;
  }
  .warnbadge {
    color: var(--warn-text);
    border-color: var(--warn);
  }
  .errbadge {
    color: var(--error);
    border-color: var(--error);
  }
  .plain {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
  }
  .warnings {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
    color: var(--warn-text);
  }
</style>
