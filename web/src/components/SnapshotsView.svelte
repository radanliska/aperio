<script lang="ts">
  import { untrack } from 'svelte';
  import type { RepositoryList } from '../api-types/RepositoryList';
  import type { RepositoryRow } from '../api-types/RepositoryRow';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { clusterHash } from '../lib/route';
  import { storage } from '../lib/storage';
  import RepositoriesPanel from './RepositoriesPanel.svelte';
  import RunningPanel from './RunningPanel.svelte';
  import SlmPolicies from './SlmPolicies.svelte';
  import SnapshotsPanel from './SnapshotsPanel.svelte';

  const TEXT = {
    nav: 'Snapshot sections',
    repositories: 'Repositories',
    snapshots: 'Snapshots',
    running: 'Running',
    policies: 'Policies',
    intro:
      'A repository is where snapshots are stored; a snapshot is a copy of indices (and, optionally, the cluster state) in one. Snapshots are incremental, so deleting one only frees the data no other snapshot uses. Every change opens a review of the exact request first.',
  };

  const REPO_KEY = 'ap.snapshots.repo';

  let { ctx, arg }: { ctx: ClusterContext; arg?: string } = $props();

  const sub = $derived(arg === 'list' ? 'list' : arg === 'running' ? 'running' : arg === 'policies' ? 'policies' : 'repos');
  const apiBase = untrack(() => ctx.apiBase);

  let repos = $state.raw<RepositoryRow[] | null>(null);
  let reposError = $state<unknown>(null);
  let repo = $state(storage.get(REPO_KEY) ?? '');

  async function loadRepos(): Promise<void> {
    try {
      const r = await api.get<RepositoryList>(`${apiBase}/repositories`);
      repos = r.repositories;
      reposError = null;
      if (!r.repositories.some((x) => x.name === repo)) repo = r.repositories[0]?.name ?? '';
    } catch (e) {
      reposError = e;
    }
  }

  function choose(name: string): void {
    repo = name;
    storage.set(REPO_KEY, name);
  }

  $effect(() => {
    untrack(() => void loadRepos());
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void loadRepos(), 5000));
</script>

<div class="view" data-testid="snapshots-view">
  <nav class="sub" aria-label={TEXT.nav}>
    <a href={clusterHash(ctx.id, 'snapshots')} class:active={sub === 'repos'} aria-current={sub === 'repos' ? 'page' : undefined} data-testid="sub-repos">{TEXT.repositories}</a>
    <a href={clusterHash(ctx.id, 'snapshots', 'list')} class:active={sub === 'list'} aria-current={sub === 'list' ? 'page' : undefined} data-testid="sub-list">{TEXT.snapshots}</a>
    <a href={clusterHash(ctx.id, 'snapshots', 'running')} class:active={sub === 'running'} aria-current={sub === 'running' ? 'page' : undefined} data-testid="sub-running">{TEXT.running}</a>
    <a href={clusterHash(ctx.id, 'snapshots', 'policies')} class:active={sub === 'policies'} aria-current={sub === 'policies' ? 'page' : undefined} data-testid="sub-policies">{TEXT.policies}</a>
  </nav>

  {#if sub === 'list'}
    <SnapshotsPanel {ctx} {apiBase} {repos} {repo} onchoose={choose} />
  {:else if sub === 'running'}
    <RunningPanel {ctx} {apiBase} />
  {:else if sub === 'policies'}
    <SlmPolicies {ctx} repositories={(repos ?? []).map((r) => r.name)} />
  {:else}
    <RepositoriesPanel {apiBase} {repos} error={reposError} intro={TEXT.intro} reload={loadRepos} onopen={(name) => { choose(name); location.hash = clusterHash(ctx.id, 'snapshots', 'list'); }} />
  {/if}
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
</style>
