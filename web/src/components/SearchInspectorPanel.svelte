<script lang="ts">
  import type { ProfileResponse } from '../api-types/ProfileResponse';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { formatInt } from '../lib/format';
  import { formatDuration } from '../lib/opsinsight';
  import { TableSort } from '../lib/tablesort.svelte';
  import {
    EXAMPLE_QUERY,
    buildProfileRequest,
    findingPath,
    findingSentence,
    formatNs,
    severityLabel,
    shardLabel,
    sharePercent,
    sortQueryFindings,
  } from '../lib/searchanalysis';
  import AccessReason from './AccessReason.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';
  import ProfileTree from './ProfileTree.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    indices: 'Indices to search',
    indicesPlaceholder: 'logs-*, orders',
    query: 'Search body (JSON)',
    profile: 'Profile',
    running: 'Profiling…',
    hint: 'The inspector runs the pasted search once against the chosen indices with profile: true and shows where the time goes, per shard. It is read-only: only search keys such as query, aggs, sort, size, from, _source, track_total_hits, highlight, post_filter, collapse, fields, runtime_mappings, min_score, search_after, stored_fields and docvalue_fields are accepted, scripts that write are refused, size is capped at 10, and the search stops after 30 seconds. It still runs the real query on the cluster, so mind expensive ones.',
    hintLabel: 'About the inspector',
    privacy: 'The query is sent to your cluster under your account and is not stored or logged by Aperio.',
    summary: 'Result',
    findings: 'Findings in this query',
    noFindings: 'No anti-patterns found in this query.',
    slowShards: 'Slowest shards',
    slowNodes: 'Slowest nodes',
    shards: 'Per-shard profile',
    cols: { shard: 'Shard', node: 'Node', time: 'Time', share: 'Share', shards: 'Shards' },
    query_: 'Query',
    collectors: 'Collectors',
    aggs: 'Aggregations',
    fetch: 'Fetch',
    rewrite: 'Rewrite',
    trimmed: 'Some nodes of this profile were left out to keep it small.',
    moreShards: (shown: number, total: number) => `The profiles of the ${formatInt(shown)} slowest of ${formatInt(total)} shards are shown.`,
    timedOut: 'The search timed out: the result is partial.',
    noProfile: 'Elasticsearch returned no profile (for example no shard was searched).',
  };

  let { apiBase }: { apiBase: string } = $props();

  let indices = $state('');
  let text = $state(EXAMPLE_QUERY);
  let valid = $state(true);
  let busy = $state(false);
  let problem = $state('');
  let error = $state<unknown>(null);
  let result = $state.raw<ProfileResponse | null>(null);
  const shardSort = new TableSort({ sort: 'time', dir: 'desc' });
  const nodeSort = new TableSort({ sort: 'time', dir: 'desc' });
  let controller: AbortController | null = null;

  const gate = $derived(access.gate('search.profile'));

  async function run(): Promise<void> {
    if (busy || gate.disabled) return;
    const built = buildProfileRequest(indices, text);
    if (!built.ok) {
      problem = built.error;
      return;
    }
    problem = '';
    error = null;
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    busy = true;
    try {
      const r = await api.post<ProfileResponse>(`${apiBase}/searchanalysis/profile`, built.body, mine.signal);
      if (controller !== mine) return;
      result = r;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) busy = false;
    }
  }

  $effect(() => () => controller?.abort());

  const findings = $derived(result ? sortQueryFindings(result.findings) : []);
  const totalNs = $derived(result?.slowest_shards.reduce((a, s) => a + s.time_ns, 0) ?? 0);
</script>

<div class="panel" data-testid="inspector-panel">
  <p class="note" data-testid="inspector-privacy">{TEXT.privacy}</p>
  <div class="form">
    <label class="field">
      <span>{TEXT.indices}</span>
      <input type="text" bind:value={indices} placeholder={TEXT.indicesPlaceholder} spellcheck="false" autocomplete="off" data-testid="inspector-indices" />
    </label>
    <div class="field">
      <span id="inspector-query-label">{TEXT.query}</span>
      <JsonEditor bind:value={text} bind:valid ariaLabel={TEXT.query} height="14rem" onsubmit={() => void run()} testid="inspector-editor" />
    </div>
    <div class="actions">
      <button type="button" class="primary" onclick={() => void run()} disabled={busy || gate.disabled || !valid} aria-describedby={gate.describedby} title={gate.reason} data-testid="inspector-run">{busy ? TEXT.running : TEXT.profile}</button>
      <AccessReason action="search.profile" />
      <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    </div>
    {#if problem}<p class="problem" role="alert" data-testid="inspector-problem">{problem}</p>{/if}
  </div>

  {#if error}
    <ErrorView {error} onretry={() => void run()} />
  {/if}

  {#if result}
    <h2 class="sec">{TEXT.summary}</h2>
    <p class="note" role="status" data-testid="inspector-summary">
      Took {formatDuration(result.took_ms)}; {result.total_hits === null ? 'hit count unknown' : `${result.total_relation === 'gte' ? 'at least ' : ''}${formatInt(result.total_hits)} hits`}; {formatInt(result.shards_total)} shards{result.shards_failed > 0 ? `, ${formatInt(result.shards_failed)} failed` : ''}.
      {#if result.timed_out}<strong>{TEXT.timedOut}</strong>{/if}
    </p>

    <h2 class="sec">{TEXT.findings}</h2>
    <div class="box" data-testid="inspector-findings">
      {#if findings.length === 0}
        <p class="note">{TEXT.noFindings}</p>
      {:else}
        <ul class="findings">
          {#each findings as f, i (i)}
            <li class={f.severity}>
              <strong>{severityLabel(f.severity)}:</strong>
              {findingSentence(f)}
              {#if f.path}<span class="where">{findingPath(f)}</span>{/if}
            </li>
          {/each}
        </ul>
      {/if}
    </div>

    {#if result.shards.length === 0}
      <p class="state">{TEXT.noProfile}</p>
    {:else}
      <h2 class="sec">{TEXT.slowShards}</h2>
      <div class="scroll">
        <table data-resize-exempt="dialog, drawer, popup or nested table" aria-label={TEXT.slowShards} data-testid="inspector-slow-shards">
          <thead>
            <tr>
              <SortTh label={TEXT.cols.shard} {...shardSort.col('shard')} />
              <SortTh label={TEXT.cols.time} {...shardSort.col('time', 'number')} />
              <SortTh label={TEXT.cols.share} {...shardSort.col('share', 'number')} />
            </tr>
          </thead>
          <tbody>
            {#each shardSort.apply(result.slowest_shards, (s, k) => (k === 'shard' ? shardLabel(s) : s.time_ns)) as s, i (i)}
              <tr>
                <td class="wrap mono">{shardLabel(s)}</td>
                <td class="num">{formatNs(s.time_ns)}</td>
                <td class="num">{sharePercent(s.time_ns, totalNs)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>

      <h2 class="sec">{TEXT.slowNodes}</h2>
      <div class="scroll">
        <table data-resize-exempt="dialog, drawer, popup or nested table" aria-label={TEXT.slowNodes} data-testid="inspector-slow-nodes">
          <thead>
            <tr>
              <SortTh label={TEXT.cols.node} {...nodeSort.col('node')} />
              <SortTh label={TEXT.cols.time} {...nodeSort.col('time', 'number')} />
              <SortTh label={TEXT.cols.shards} {...nodeSort.col('shards', 'number')} />
            </tr>
          </thead>
          <tbody>
            {#each nodeSort.apply(result.slowest_nodes, (n, k) => (k === 'node' ? n.node : k === 'time' ? n.time_ns : n.shards), (n) => n.node) as n (n.node)}
              <tr>
                <td class="wrap">{n.node}</td>
                <td class="num">{formatNs(n.time_ns)}</td>
                <td class="num">{formatInt(n.shards)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>

      <h2 class="sec">{TEXT.shards}</h2>
      {#if result.profiled_shards > result.shards.length}
        <p class="note">{TEXT.moreShards(result.shards.length, result.profiled_shards)}</p>
      {/if}
      <div class="shards">
        {#each result.shards as s, i (i)}
          <details class="shard" data-testid="inspector-shard">
            <summary>
              <span class="mono">{shardLabel(s)}</span>
              <span class="tag">{formatNs(s.time_ns)}</span>
              {#if s.trimmed}<span class="tag">trimmed</span>{/if}
            </summary>
            {#if s.trimmed}<p class="note">{TEXT.trimmed}</p>{/if}
            {#if s.query.length > 0}
              <h3>{TEXT.query_}</h3>
              <ProfileTree nodes={s.query} total={s.time_ns} id="s{i}q" label="{TEXT.query_} {shardLabel(s)}" />
            {/if}
            {#if s.rewrite_ns > 0}<p class="note">{TEXT.rewrite}: {formatNs(s.rewrite_ns)}</p>{/if}
            {#if s.collectors.length > 0}
              <h3>{TEXT.collectors}</h3>
              <ul class="plain">
                {#each s.collectors as c, ci (ci)}<li><span class="mono">{c.name}</span> ({c.reason}): {formatNs(c.time_ns)}</li>{/each}
              </ul>
            {/if}
            {#if s.aggregations.length > 0}
              <h3>{TEXT.aggs}</h3>
              <ProfileTree nodes={s.aggregations} total={s.time_ns} id="s{i}a" label="{TEXT.aggs} {shardLabel(s)}" />
            {/if}
            {#if s.fetch}
              <h3>{TEXT.fetch}</h3>
              <ProfileTree nodes={[s.fetch]} total={s.time_ns} id="s{i}f" label="{TEXT.fetch} {shardLabel(s)}" />
            {/if}
          </details>
        {/each}
      </div>
    {/if}
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    padding-bottom: 24px;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 4px 16px 8px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    color: var(--text-muted);
  }
  .field input {
    width: 100%;
    box-sizing: border-box;
    max-width: 40rem;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .problem {
    margin: 0;
    padding: 6px 10px;
    border-left: 4px solid var(--error);
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
    overflow-wrap: anywhere;
  }
  .box {
    padding: 4px 16px;
  }
  .shards {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 0 16px;
  }
  .shard {
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
  }
  .shard summary {
    cursor: pointer;
    padding: 6px 10px;
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .shard h3 {
    margin: 8px 10px 2px;
    font-size: 13px;
    color: var(--text-muted);
  }
  .plain {
    margin: 0;
    padding: 0 10px 8px 28px;
    font-size: 13px;
  }
  @media (max-width: 700px) {
    .form,
    .box,
    .shards {
      padding-left: 8px;
      padding-right: 8px;
    }
  }
</style>
