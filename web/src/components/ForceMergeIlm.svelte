<script lang="ts">
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { ForceMergeIlmResponse } from '../api-types/ForceMergeIlmResponse';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatDateTime, formatInt } from '../lib/format';
  import { ilmFindingText, ilmSnippet, ilmSnippetHelp, severityLabel } from '../lib/forcemerge';
  import { clusterHash } from '../lib/route';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    refresh: 'Refresh',
    checkedAt: 'Checked',
    loading: 'Reading the ILM policies…',
    hint: 'Read-only suggestions: nothing is applied. A forcemerge belongs in the warm phase, when the index no longer receives writes, and only when the index lives long enough afterwards to profit from it. A policy without a forcemerge action is reported when at least a few of its warm or cold indices have many segments per shard; that check reads the segments of the largest candidates only (a sample), so it is an indication, not a full count.',
    hintLabel: 'About the ILM suggestions',
    findings: 'Findings',
    none: 'No problem found in the forcemerge actions of the policies.',
    policies: 'Policies with a forcemerge action',
    noPolicies: 'No policy has a forcemerge action.',
    codec: 'Also set index_codec best_compression (smaller indices, slower reads; for cold data)',
    snippet: 'Snippet',
    copy: 'Copy',
    copied: 'Copied.',
    copyFailed: 'Could not copy.',
    openIlm: 'Open ILM',
    usedBy: 'Used by {i} indices and {d} data streams',
    ofTotal: '{p} of {t} policies have a forcemerge action.',
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  let data = $state.raw<ForceMergeIlmResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let codec = $state(false);
  let copied = $state<Record<string, 'ok' | 'failed'>>({});
  let controller: AbortController | null = null;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<ForceMergeIlmResponse>(`${apiBase}/forcemerge/ilm`, undefined, mine.signal);
      if (controller !== mine) return;
      data = r;
      error = null;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) loading = false;
    }
  }

  $effect(() => {
    untrack(() => void load());
    return () => controller?.abort();
  });

  async function copy(key: string, text: string): Promise<void> {
    let ok = false;
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch {
      try {
        const ta = document.createElement('textarea');
        ta.value = text;
        ta.style.position = 'fixed';
        ta.style.opacity = '0';
        document.body.appendChild(ta);
        ta.select();
        ok = document.execCommand('copy');
        ta.remove();
      } catch {
        ok = false;
      }
    }
    copied = { ...copied, [key]: ok ? 'ok' : 'failed' };
  }

  const usage = (i: number, d: number) => TEXT.usedBy.replace('{i}', formatInt(i)).replace('{d}', formatInt(d));
</script>

<div class="panel" data-testid="fm-ilm">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading} data-testid="fm-ilm-refresh">{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    <label class="check">
      <input type="checkbox" bind:checked={codec} data-testid="fm-codec" />
      <span>{TEXT.codec}</span>
    </label>
    {#if data}<span class="when" data-testid="fm-ilm-checked">{TEXT.checkedAt} {formatDateTime(data.taken_at)}</span>{/if}
  </div>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <p class="state"><Loading text={TEXT.loading} /></p>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    <p class="summary">{TEXT.ofTotal.replace('{p}', formatInt(data.policies.length)).replace('{t}', formatInt(data.policies_total))}</p>

    <section aria-label={TEXT.findings}>
      <h2>{TEXT.findings}</h2>
      {#if data.findings.length === 0}
        <p class="state" data-testid="fm-ilm-none">{TEXT.none}</p>
      {:else}
        <ul class="findings">
          {#each data.findings as f, i (`${f.policy}/${f.code}/${f.phase}`)}
            {@const key = `${f.policy}/${f.code}/${f.phase}`}
            {@const text = ilmSnippet(f, data.min_age_days, codec)}
            <li class="finding {f.severity}" data-testid="fm-ilm-finding">
              <p>
                <span class="badge {f.severity}">{severityLabel(f.severity)}</span>
                {ilmFindingText(f, data.min_remaining_lifetime_days)}
              </p>
              <p class="muted">{usage(f.in_use_indices, f.in_use_data_streams)}. {ilmSnippetHelp(f)}</p>
              <div class="snip">
                <span class="muted" id="snip-{i}">{TEXT.snippet}</span>
                <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
                <pre aria-labelledby="snip-{i}" tabindex="0">{text}</pre>
                <button type="button" onclick={() => void copy(key, text)}>{TEXT.copy}</button>
                {#if copied[key] === 'ok'}<span class="muted" role="status">{TEXT.copied}</span>{/if}
                {#if copied[key] === 'failed'}<span class="muted" role="status">{TEXT.copyFailed}</span>{/if}
              </div>
            </li>
          {/each}
        </ul>
      {/if}
    </section>

    <section aria-label={TEXT.policies}>
      <h2>{TEXT.policies}</h2>
      {#if data.policies.length === 0}
        <p class="state">{TEXT.noPolicies}</p>
      {:else}
        <ul class="policies">
          {#each data.policies as p (p.name)}
            <li>
              <strong>{p.name}</strong>: forcemerge in {p.phases.join(', ')}.
              <span class="muted">{usage(p.in_use_indices, p.in_use_data_streams)}.</span>
            </li>
          {/each}
        </ul>
      {/if}
      <p><a href={clusterHash(ctx.id, 'ilm')}>{TEXT.openIlm}</a></p>
    </section>
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    padding: 0 16px 16px;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 0;
    flex-wrap: wrap;
  }
  .when {
    margin-left: auto;
    color: var(--text-muted);
    font-size: 13px;
  }
  .check {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  h2 {
    font-size: 15px;
    margin: 12px 0 6px;
  }
  .state {
    color: var(--text-muted);
    padding: 12px 0;
  }
  .summary,
  .muted {
    color: var(--text-muted);
    font-size: 13px;
    margin: 4px 0;
    overflow-wrap: anywhere;
  }
  .findings,
  .policies {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .finding {
    border: 1px solid var(--border);
    border-left: 6px solid var(--text-muted);
    border-radius: 6px;
    background: var(--surface);
    padding: 8px 12px;
  }
  .finding.warning {
    border-left-color: var(--warn);
  }
  .finding p {
    margin: 4px 0;
    overflow-wrap: anywhere;
  }
  .badge {
    font-size: 12px;
    font-weight: 600;
    padding: 1px 8px;
    border-radius: 10px;
    border: 1px solid var(--border);
    margin-right: 6px;
  }
  .badge.warning {
    color: var(--warn-text);
    border-color: var(--warn);
  }
  pre {
    margin: 4px 0;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg);
    overflow-x: auto;
    font-size: 13px;
  }
  @media (max-width: 700px) {
    .panel {
      padding-left: 8px;
      padding-right: 8px;
    }
  }
</style>
