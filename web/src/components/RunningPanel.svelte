<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import Loading from './Loading.svelte';
  import type { RestoreShard } from '../api-types/RestoreShard';
  import type { RestoresResponse } from '../api-types/RestoresResponse';
  import type { SnapshotStatusResponse } from '../api-types/SnapshotStatusResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import { keysGone } from '../lib/notify';
  import { clusterLabel, notifyEnded } from '../lib/notifyBrowser';
  import { formatElapsed, snapshotPercent } from '../lib/snapshots';
  import { TableSort } from '../lib/tablesort.svelte';
  import ErrorView from './ErrorView.svelte';
  import ProgressBar from './ProgressBar.svelte';
  import SortTh from './SortTh.svelte';
  import StateBadge from './StateBadge.svelte';

  const TEXT = {
    snapshotsTitle: 'Snapshots in progress',
    restoresTitle: 'Restores in progress',
    noSnapshots: 'No snapshot is running.',
    noRestores: 'No restore is running.',
    loading: 'Loading…',
    refresh: 'Refresh',
    asOf: (time: string) => `as of ${time}`,
    shards: (done: number, total: number, failed: number) =>
      `${formatInt(done)} of ${formatInt(total)} shards done${failed > 0 ? `, ${formatInt(failed)} failed` : ''}`,
    snapshotBar: (repo: string, name: string) => `Progress of snapshot ${name} in ${repo}`,
    bytes: (done: number | null, total: number | null) => (done === null || total === null ? '' : `${formatBytes(done)} of ${formatBytes(total)}`),
    elapsed: (ms: number | null) => `running for ${formatElapsed(ms)}`,
    restoreBar: (index: string) => `Restore progress of ${index}`,
    restoreShards: (n: number) => `${formatInt(n)} ${n === 1 ? 'shard' : 'shards'} recovering`,
    shardTable: (index: string) => `Shards of ${index}`,
    shardCols: { shard: 'Shard', stage: 'Stage', node: 'Node', progress: 'Progress', time: 'Time' },
    shardBar: (index: string, shard: number) => `Restore progress of ${index} shard ${shard}`,
    more: (n: number) => `${formatInt(n)} more ${n === 1 ? 'index' : 'indices'} not listed.`,
    restoreNote:
      'A shard drops out of this list when it has finished, so the percentage is over the shards that are still recovering.',
    columns: { snapshot: 'Snapshot', state: 'State', started: 'Started', progress: 'Progress' },
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  let snaps = $state.raw<SnapshotStatusResponse | null>(null);
  let restores = $state.raw<RestoresResponse | null>(null);
  // One order for the shard table of every restoring index.
  const shardSort = new TableSort({ sort: 'shard', dir: 'asc' });
  const shardValue = (s: RestoreShard, k: string): string | number | null =>
    k === 'shard' ? s.shard : k === 'stage' ? s.stage : k === 'node' ? s.target_node : k === 'progress' ? s.bytes_percent : s.time_ms;
  let snapError = $state<unknown>(null);
  let restoreError = $state<unknown>(null);

  // A snapshot is told apart by repository and name; the names shown in a notification are kept from the answer before.
  const snapKey = (s: { repository: string; snapshot: string }): string => `${s.repository}/${s.snapshot}`;
  let snapNames = new Map<string, string>();
  function rememberSnaps(r: SnapshotStatusResponse): void {
    snapNames = new Map(r.snapshots.map((s) => [snapKey(s), `${s.snapshot} in ${s.repository}`]));
  }

  async function load(): Promise<void> {
    await Promise.all([
      api
        .get<SnapshotStatusResponse>(`${apiBase}/snapshot-status`)
        .then((r) => {
          const gone = keysGone(snaps?.snapshots.map(snapKey) ?? null, r.snapshots.map(snapKey), true);
          if (gone.length > 0) notifyEnded({ kind: 'snapshot', cluster: clusterLabel(ctx), names: gone.map((k) => snapNames.get(k) ?? k) });
          rememberSnaps(r);
          snaps = r;
          snapError = null;
        })
        .catch((e: unknown) => {
          snapError = e;
        }),
      api
        .get<RestoresResponse>(`${apiBase}/restores`)
        .then((r) => {
          // The list is capped, so a missing index proves nothing unless the cap was not reached.
          const gone = keysGone(restores?.indices.map((i) => i.index) ?? null, r.indices.map((i) => i.index), r.indices_total === r.indices.length);
          if (gone.length > 0) notifyEnded({ kind: 'restore', cluster: clusterLabel(ctx), names: gone });
          restores = r;
          restoreError = null;
        })
        .catch((e: unknown) => {
          restoreError = e;
        }),
    ]);
  }

  $effect(() => {
    void load();
  });
  // The selector of the top bar (and a manual refresh) drive this; every tick asks again because progress changes all the time.
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void load(), 1000));

  const asOf = $derived(snaps ? new Date(snaps.taken_at).toLocaleTimeString([], { hour12: false }) : '');
</script>

<div class="panel" data-testid="running-panel">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} data-testid="running-refresh">{TEXT.refresh}</button>
    {#if asOf}<span class="asof">{TEXT.asOf(asOf)}</span>{/if}
  </div>

  <section aria-labelledby="run-snaps">
    <h2 id="run-snaps">{TEXT.snapshotsTitle}</h2>
    {#if snapError}
      <ErrorView error={snapError} onretry={() => void load()} compact />
    {:else if snaps === null}
      <div class="muted"><Loading text={TEXT.loading} /></div>
    {:else if snaps.snapshots.length === 0}
      <p class="muted" data-testid="running-no-snapshots">{TEXT.noSnapshots}</p>
    {:else}
      <ul class="cards" data-testid="running-snapshots">
        {#each snaps.snapshots as s (`${s.repository}/${s.snapshot}`)}
          <li class="card" data-testid="running-snapshot">
            <div class="head">
              <span class="mono strong">{s.snapshot}</span>
              <span class="muted">{s.repository}</span>
              <StateBadge state={s.state} />
              <span class="muted">{s.start_time === null ? EM_DASH : formatDateTime(s.start_time)}</span>
              <span class="muted">{TEXT.elapsed(s.elapsed_ms)}</span>
            </div>
            <ProgressBar value={snapshotPercent(s)} label={TEXT.snapshotBar(s.repository, s.snapshot)} detail={TEXT.bytes(s.bytes_processed, s.bytes_total)} />
            <div class="muted small">{TEXT.shards(s.shards.done, s.shards.total, s.shards.failed)}</div>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section aria-labelledby="run-restores">
    <h2 id="run-restores">{TEXT.restoresTitle}</h2>
    {#if restoreError}
      <ErrorView error={restoreError} onretry={() => void load()} compact />
    {:else if restores === null}
      <div class="muted"><Loading text={TEXT.loading} /></div>
    {:else if restores.indices.length === 0}
      <p class="muted" data-testid="running-no-restores">{TEXT.noRestores}</p>
    {:else}
      <ul class="cards" data-testid="running-restores">
        {#each restores.indices as r (r.index)}
          <li class="card" data-testid="running-restore">
            <div class="head">
              <span class="mono strong">{r.index}</span>
              <span class="muted">{TEXT.restoreShards(r.shards_active)}</span>
            </div>
            <ProgressBar value={r.bytes_percent} label={TEXT.restoreBar(r.index)} detail={TEXT.bytes(r.bytes_recovered, r.bytes_total)} />
            <details>
              <summary>{TEXT.shardTable(r.index)}</summary>
              <table data-resize-exempt="scrolls inside a fixed layout, not resizable yet" aria-label={TEXT.shardTable(r.index)}>
                <thead>
                  <tr>
                    <SortTh label={TEXT.shardCols.shard} {...shardSort.col('shard', 'number')} />
                    <SortTh label={TEXT.shardCols.stage} {...shardSort.col('stage')} />
                    <SortTh label={TEXT.shardCols.node} {...shardSort.col('node')} />
                    <SortTh label={TEXT.shardCols.progress} {...shardSort.col('progress', 'number')} />
                    <SortTh label={TEXT.shardCols.time} {...shardSort.col('time', 'number')} />
                  </tr>
                </thead>
                <tbody>
                  {#each shardSort.apply(r.shards, shardValue, (s) => String(s.shard).padStart(8, '0')) as sh (sh.shard)}
                    <tr>
                      <td>{sh.shard}</td>
                      <td>{sh.stage}</td>
                      <td class="mono">{#if sh.target_node}<EntityLink cluster={ctx.id} kind="node" name={sh.target_node} />{:else}{EM_DASH}{/if}</td>
                      <td class="bar"><ProgressBar value={sh.bytes_percent} label={TEXT.shardBar(r.index, sh.shard)} detail={TEXT.bytes(sh.bytes_recovered, sh.bytes_total)} /></td>
                      <td>{formatElapsed(sh.time_ms)}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </details>
          </li>
        {/each}
      </ul>
      {#if restores.indices_total > restores.indices.length}
        <p class="muted">{TEXT.more(restores.indices_total - restores.indices.length)}</p>
      {/if}
      <p class="muted small">{TEXT.restoreNote}</p>
    {/if}
  </section>
</div>

<style>
  .panel {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 0 16px 16px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 0 0;
  }
  .asof {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  h2 {
    font-size: 15px;
    margin: 10px 0 4px;
  }
  .cards {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    padding: 8px 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
  .strong {
    font-weight: 600;
  }
  .muted {
    color: var(--text-muted);
    margin: 0;
  }
  .small {
    font-size: 12.5px;
  }
  details summary {
    cursor: pointer;
    color: var(--text-muted);
    font-size: 13px;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 12.5px;
    margin-top: 4px;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 3px 8px;
    border-bottom: 1px solid var(--row-border);
  }
  table :global(th) {
    color: var(--text-muted);
    font-weight: 600;
  }
  td.bar {
    min-width: 200px;
  }
</style>
