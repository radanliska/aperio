<script lang="ts">
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { ClusterSettings } from '../api-types/ClusterSettings';
  import type { ClusterSettingsAck } from '../api-types/ClusterSettingsAck';
  import type { ClusterSettingsUpdate } from '../api-types/ClusterSettingsUpdate';
  import type { SettingsCatalog } from '../api-types/SettingsCatalog';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { followRefresh } from '../lib/autorefresh';
  import { Section } from '../lib/detail.svelte';
  import { router } from '../lib/router.svelte';
  import { SettingsEdits, type ClusterTarget, type SettingValue } from '../lib/settingsedit.svelte';
  import { compileCatalog, majorOf } from '../lib/settingscat';
  import ClusterSettingsEditor from './ClusterSettingsEditor.svelte';
  import ErrorView from './ErrorView.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const base = `${untrack(() => ctx.apiBase)}/settings`;
  const settings = new Section<ClusterSettings>(async (signal) => ({ data: await api.get<ClusterSettings>(base, undefined, signal) }));
  // Every setting there is (about 900): loaded once, reloaded after a change.
  const withDefaults = new Section<ClusterSettings>(async (signal) => ({
    data: await api.get<ClusterSettings>(base, { defaults: true }, signal),
  }));
  const major = $derived(majorOf(ctx.summary?.es_version));
  const catalogSection = new Section<SettingsCatalog>(async (signal) => ({
    data: await api.get<SettingsCatalog>(`${base}/catalog`, untrack(() => major) === undefined ? undefined : { major: untrack(() => major) }, signal),
  }));
  const edits = new SettingsEdits();
  // A `?q=` in the route (a link from the Allocation screen) is what the filter starts with.
  const routeQ = untrack(() => (router.route.name === 'cluster' && router.route.tab === 'settings' ? (router.route.q ?? '') : ''));

  const catalog = $derived(catalogSection.data ? compileCatalog(catalogSection.data) : null);

  $effect(() => {
    untrack(() => {
      void settings.load();
      void withDefaults.load();
    });
    return () => {
      settings.abort();
      withDefaults.abort();
      catalogSection.abort();
    };
  });

  // The catalog depends on the Elasticsearch major version: load it once that is known. Without a
  // summary (still loading, or failed) it is loaded for the newest version after a short wait.
  $effect(() => {
    const m = major;
    if (m !== undefined) {
      untrack(() => void catalogSection.load());
      return;
    }
    const timer = setTimeout(() => void catalogSection.load(), 1500);
    return () => clearTimeout(timer);
  });

  // Follow the refresh interval, but never replace the view while the user has staged changes.
  $effect(() =>
    followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => {
      if (settings.loadedAt === null || edits.keys.length > 0) return;
      void settings.load({ silent: true });
    }),
  );

  async function apply(target: ClusterTarget, payload: Record<string, SettingValue>): Promise<void> {
    const body: ClusterSettingsUpdate = { [target]: payload };
    await api.put<ClusterSettingsAck>(base, body);
    await Promise.all([settings.load({ silent: true }), withDefaults.load({ silent: true })]);
    void ctx.refreshNow(); // allocation changes and the like show up in the summary
  }

  // Show the editor once the defaults and the catalog are in (or failed): before that every
  // setting would count as not dynamic and the list would flicker.
  const settled = $derived(
    (withDefaults.status === 'ready' || withDefaults.status === 'error') && (catalogSection.status === 'ready' || catalogSection.status === 'error'),
  );
  const clusterName = $derived(ctx.summary?.cluster_name ?? ctx.id);
  // The explicit values come from the light request (it refreshes often); the defaults list only changes after a write.
  const persistent = $derived(settings.data?.persistent ?? {});
  const transient = $derived(settings.data?.transient ?? {});
</script>

<div class="page">
  <header class="head">
    <h1>Cluster settings</h1>
    <p class="muted">
      Every setting of the cluster. Dynamic settings can be edited and written to the persistent or the transient
      settings; changes apply to the whole cluster.
    </p>
  </header>

  {#if settings.status === 'idle' || settings.status === 'loading' || (settings.status === 'ready' && !settled)}
    <div class="state"><Loading text="Loading cluster settings…" /></div>
  {:else if settings.status === 'error'}
    <ErrorView error={settings.error} onretry={() => void settings.load()} />
  {:else if settings.data}
    <ClusterSettingsEditor
      entity={clusterName}
      {persistent}
      {transient}
      defaults={withDefaults.data?.defaults ?? null}
      defaultsError={withDefaults.status === 'error' ? withDefaults.error : null}
      {catalog}
      catalogError={catalogSection.status === 'error' ? catalogSection.error : null}
      {edits}
      {apply}
      initialSearch={routeQ}
    />
  {/if}
</div>

<style>
  .page {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .head {
    padding: 10px 16px 0;
  }
  h1 {
    font-size: 18px;
  }
  .muted {
    color: var(--text-muted);
    margin: 2px 0 0;
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
</style>
