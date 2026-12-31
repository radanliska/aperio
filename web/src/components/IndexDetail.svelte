<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  import { tick, untrack } from 'svelte';
  import type { IlmIndexDetail } from '../api-types/IlmIndexDetail';
  import type { IndexAliases } from '../api-types/IndexAliases';
  import type { IndexDetail } from '../api-types/IndexDetail';
  import type { IndexMappings } from '../api-types/IndexMappings';
  import type { IndexRow } from '../api-types/IndexRow';
  import type { IndexSettings } from '../api-types/IndexSettings';
  import type { IndexStats } from '../api-types/IndexStats';
  import type { ShardRow } from '../api-types/ShardRow';
  import type { ShardsResponse } from '../api-types/ShardsResponse';
  import type { Window } from '../api-types/Window';
  import { ApiError, api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { followRefresh } from '../lib/autorefresh';
  import { Section } from '../lib/detail.svelte';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import { clusterHash } from '../lib/route';
  import { SettingsEdits, type SettingValue } from '../lib/settingsedit.svelte';
  import ErrorView from './ErrorView.svelte';
  import HealthDot from './HealthDot.svelte';
  import IndexAliasesPanel from './IndexAliasesPanel.svelte';
  import IndexIlmPanel from './IndexIlmPanel.svelte';
  import IndexShards from './IndexShards.svelte';
  import IndexStatsView from './IndexStatsView.svelte';
  import MappingTree from './MappingTree.svelte';
  import RateChips from './RateChips.svelte';
  import SettingsEditor from './SettingsEditor.svelte';

  let { ctx, arg, sub: routeSub }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();

  const name = untrack(() => arg ?? '');
  const base = `${untrack(() => ctx.apiBase)}/indices/${encodeURIComponent(name)}`;

  type SubTab = 'settings' | 'mappings' | 'stats' | 'shards' | 'aliases' | 'ilm';
  const SUBTABS: ReadonlyArray<{ id: SubTab; label: string }> = [
    { id: 'settings', label: 'Settings' },
    { id: 'mappings', label: 'Mappings' },
    { id: 'stats', label: 'Stats' },
    { id: 'shards', label: 'Shards' },
    { id: 'aliases', label: 'Aliases' },
    { id: 'ilm', label: 'ILM' },
  ];
  // `#/c/<cluster>/index/<name>/<section>` opens that section (a link from a shard list, for example).
  const subOf = (v: string | undefined): SubTab => SUBTABS.find((t) => t.id === v)?.id ?? 'settings';
  let sub = $state<SubTab>(untrack(() => subOf(routeSub)));
  $effect(() => {
    if (routeSub !== undefined) sub = subOf(routeSub);
  });

  const TEXT = {
    edit: 'Edit settings',
    editTitle: 'Open the settings editor: change settings, including the ILM policy, with a review before anything is sent',
    explore: 'Explore documents',
    exploreTitle: 'Browse, search, and edit the documents of this index in the Data explorer',
    unreachable: 'This index was not found, or your account has no permission to see it.',
  } as const;

  /** What the closed flag of the answer says (learned with the stats section). */
  let closedFromStats = $state<boolean | null>(null);
  let row = $state.raw<IndexRow | null>(null);
  let rowError = $state.raw<unknown>(null);

  /** The data stream this index backs (`data_stream` of the detail answer), if any. */
  let dataStream = $state<string | null>(null);

  const settings = new Section<IndexSettings>(async (signal) => {
    const d = await api.get<IndexDetail>(base, { sections: 'settings' }, signal);
    if (!signal.aborted) dataStream = d.data_stream ?? null;
    return d.settings;
  });
  const defaultsSection = new Section<IndexSettings>(async (signal) => {
    const d = await api.get<IndexDetail>(base, { sections: 'settings', defaults: true }, signal);
    return d.settings;
  });
  const mappings = new Section<IndexMappings>(async (signal) => {
    const d = await api.get<IndexDetail>(base, { sections: 'mappings' }, signal);
    return d.mappings;
  });
  const stats = new Section<IndexStats>(async (signal) => {
    const d = await api.get<IndexDetail>(base, { sections: 'stats' }, signal);
    if (d.closed !== null) closedFromStats = d.closed;
    return d.stats;
  });
  const shards = new Section<ShardRow[]>(async (signal) => {
    const d = await api.get<ShardsResponse>(`${ctx.apiBase}/shards`, { index: name }, signal);
    return { data: d.shards };
  });
  const aliases = new Section<IndexAliases>(async (signal) => ({
    data: await api.get<IndexAliases>(`${base}/aliases`, undefined, signal),
  }));
  const ilm = new Section<IlmIndexDetail>(async (signal) => ({
    data: await api.get<IlmIndexDetail>(`${base}/ilm`, undefined, signal),
  }));
  const edits = new SettingsEdits();
  let showDefaults = $state(false);

  const closed = $derived(closedFromStats ?? (row ? row.status === 'close' : null));
  /** The settings of the index were refused or the index does not exist: one sentence for both. */
  const unreachable = $derived(
    settings.status === 'error' && settings.error instanceof ApiError && (settings.error.status === 403 || settings.error.status === 404),
  );

  function sectionOf(t: SubTab): Section<unknown> {
    return (
      t === 'settings' ? settings : t === 'mappings' ? mappings : t === 'stats' ? stats : t === 'aliases' ? aliases : t === 'ilm' ? ilm : shards
    ) as Section<unknown>;
  }

  async function loadRow(): Promise<void> {
    try {
      // `q` is a substring match; the exact name is picked out of the (name sorted) answer.
      const w = await api.get<Window<IndexRow>>(`${ctx.apiBase}/indices`, { q: name, limit: 500, sort: 'name' });
      row = w.rows.find((r) => r.name === name) ?? null;
      rowError = null;
    } catch (e) {
      rowError = e;
    }
  }

  $effect(() => {
    if (name === '') return;
    untrack(() => void loadRow());
    return () => {
      for (const s of [settings, defaultsSection, mappings, stats, shards, aliases, ilm]) s.abort();
    };
  });

  // Sections load lazily, when their tab is opened for the first time.
  $effect(() => {
    const t = sub;
    if (name === '') return;
    untrack(() => {
      const s = sectionOf(t);
      if (s.loaded) return;
      if (t === 'stats' && closed === true) return;
      void s.load();
    });
  });

  // Follows the refresh interval and manual refreshes: keeps the header and the visible live section current.
  $effect(() => {
    if (name === '') return;
    return followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => {
      void loadRow();
      const s = sectionOf(untrack(() => sub));
      if (s.loadedAt === null || untrack(() => sub) === 'mappings') return;
      if (untrack(() => sub) === 'settings' && edits.keys.length > 0) return; // never replace what the user is editing
      void s.load({ silent: true });
    });
  });

  function onShowDefaults(on: boolean) {
    showDefaults = on;
    if (on && !defaultsSection.loaded) void defaultsSection.load();
  }

  async function applySettings(payload: Record<string, SettingValue>): Promise<void> {
    await api.put(`${base}/settings`, { settings: payload });
    await settings.load({ silent: true });
    if (defaultsSection.loaded) void defaultsSection.load({ silent: true });
    void loadRow(); // replica changes show in the header
  }

  function reloadActive() {
    void sectionOf(sub).load({ silent: true });
  }

  /** Opens the Settings section and puts the cursor in the ILM policy field. */
  async function editSettings() {
    sub = 'settings';
    await tick();
    // The editor appears once the settings are loaded.
    for (let i = 0; i < 20; i++) {
      const input = document.querySelector<HTMLInputElement>('[data-testid="ilm-field-policy-input"]');
      if (input) {
        input.focus();
        return;
      }
      // An index without a policy shows a collapsed line first: open it, the next round finds the input.
      document.querySelector<HTMLButtonElement>('[data-testid="ilm-field-assign"]')?.click();
      await new Promise((r) => setTimeout(r, 100));
    }
  }

  const loadingActive = $derived(sectionOf(sub).refreshing || sectionOf(sub).status === 'loading');
</script>

{#if name === ''}
  <p class="state">No index selected. <a href={clusterHash(ctx.id, 'indices')}>Go to the indices</a>.</p>
{:else}
<div class="page">
  <header class="head">
    <a class="back" href={clusterHash(ctx.id, 'indices')}>&larr; All indices</a>
    <div class="titleline">
      <h1 class="name" title={name}>{name}</h1>
      {#if row?.health}<HealthDot status={row.health} />{/if}
      {#if closed === true}
        <span class="closed" data-testid="closed-badge">closed</span>
      {:else if row}
        <span class="status">{row.status}</span>
      {/if}
      <span class="spacer"></span>
      <a class="explore" href={clusterHash(ctx.id, 'explorer', name)} title={TEXT.exploreTitle} data-testid="index-explore">{TEXT.explore}</a>
      <button type="button" onclick={() => void editSettings()} title={TEXT.editTitle} data-testid="index-edit-settings">{TEXT.edit}</button>
    </div>
    {#if dataStream}
      <!-- The deep link of the data stream detail: `#/c/<cluster>/datastreams/<name>`. -->
      <a class="dslink" href={entityHref(ctx.id, 'datastream', dataStream)} data-testid="index-data-stream">Data stream: {dataStream}</a>
    {/if}
    {#if row}
      <dl class="facts" aria-label="Index summary">
        <div><dt>Primaries</dt><dd>{formatInt(row.pri)}</dd></div>
        <div><dt>Replicas</dt><dd>{formatInt(row.rep)}</dd></div>
        <div><dt>Documents</dt><dd>{row.docs === null ? EM_DASH : formatInt(row.docs)}</dd></div>
        <div><dt>Store size</dt><dd>{formatBytes(row.store_bytes)}</dd></div>
        <div><dt>Created</dt><dd>{formatDateTime(row.created)}</dd></div>
      </dl>
      {#if closed !== true}<RateChips {ctx} kind="index" {name} />{/if}
    {:else if rowError}
      <span class="muted">The summary could not be loaded.</span>
    {/if}
  </header>

  {#if unreachable}
    <p class="unreachable" role="status" data-testid="index-unreachable">{TEXT.unreachable}</p>
  {/if}

  <div class="subtabs" role="tablist" aria-label="Index detail sections">
    {#each SUBTABS as t (t.id)}
      <button
        type="button"
        role="tab"
        id="tab-{t.id}"
        aria-selected={sub === t.id}
        aria-controls="panel"
        class:active={sub === t.id}
        onclick={() => (sub = t.id)}>{t.label}{#if t.id === 'settings' && edits.keys.length > 0}<span class="dot" title="Pending changes"></span>{/if}</button
      >
    {/each}
    <span class="spacer"></span>
    <button type="button" class="reload" onclick={reloadActive} disabled={loadingActive}>
      {loadingActive ? 'Reloading…' : 'Reload'}
    </button>
  </div>

  <div class="panel" id="panel" role="tabpanel" aria-labelledby="tab-{sub}">
    {#if sub === 'settings'}
      {#if settings.status === 'loading' || settings.status === 'idle'}
        <div class="state"><Loading text="Loading settings…" /></div>
      {:else if settings.status === 'error'}
        <ErrorView error={settings.error} onretry={() => void settings.load()} />
      {:else if settings.data}
        <SettingsEditor
          scope="index"
          entity={name}
          explicit={settings.data.settings}
          {edits}
          {showDefaults}
          onshowdefaults={onShowDefaults}
          defaults={defaultsSection.data?.defaults ?? null}
          defaultsLoading={defaultsSection.status === 'loading'}
          defaultsError={defaultsSection.status === 'error' ? defaultsSection.error : null}
          apiBase={ctx.apiBase}
          apply={applySettings}
        />
      {/if}
    {:else if sub === 'mappings'}
      {#if mappings.status === 'loading' || mappings.status === 'idle'}
        <div class="state"><Loading text="Loading mappings…" /></div>
      {:else if mappings.status === 'error'}
        <ErrorView error={mappings.error} onretry={() => void mappings.load()} />
      {:else if mappings.data}
        <MappingTree {name} data={mappings.data} />
      {/if}
    {:else if sub === 'stats'}
      {#if closed === true}
        <p class="state" data-testid="closed-note">
          This index is closed. Statistics are only available for open indices. Open it from the indices list to see them.
        </p>
      {:else if stats.status === 'loading' || stats.status === 'idle'}
        <div class="state"><Loading text="Loading statistics…" /></div>
      {:else if stats.status === 'error'}
        <ErrorView error={stats.error} onretry={() => void stats.load()} />
      {:else if stats.status === 'na'}
        <p class="state">No statistics are available for this index.</p>
      {:else if stats.data}
        <IndexStatsView stats={stats.data} />
      {/if}
    {:else if sub === 'aliases'}
      {#if aliases.status === 'loading' || aliases.status === 'idle'}
        <div class="state"><Loading text="Loading aliases…" /></div>
      {:else if aliases.status === 'error'}
        <ErrorView error={aliases.error} onretry={() => void aliases.load()} />
      {:else if aliases.data}
        <IndexAliasesPanel
          apiBase={ctx.apiBase}
          clusterId={ctx.id}
          {name}
          data={aliases.data}
          onchanged={() => void aliases.load({ silent: true })}
        />
      {/if}
    {:else if sub === 'ilm'}
      {#if ilm.status === 'loading' || ilm.status === 'idle'}
        <div class="state"><Loading text="Loading the lifecycle state…" /></div>
      {:else if ilm.status === 'error'}
        <ErrorView error={ilm.error} onretry={() => void ilm.load()} />
      {:else if ilm.data}
        <IndexIlmPanel clusterId={ctx.id} {name} data={ilm.data} />
      {/if}
    {:else if shards.status === 'loading' || shards.status === 'idle'}
      <div class="state"><Loading text="Loading shards…" /></div>
    {:else if shards.status === 'error'}
      <ErrorView error={shards.error} onretry={() => void shards.load()} />
    {:else if shards.data}
      <IndexShards clusterId={ctx.id} shards={shards.data} />
    {/if}
  </div>
</div>
{/if}

<style>
  .page {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .head {
    padding: 10px 16px 6px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .back {
    font-size: 13px;
    width: fit-content;
  }
  .explore {
    padding: 2px 10px;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface);
    color: var(--text);
    text-decoration: none;
  }
  .explore:hover {
    border-color: var(--accent);
  }
  .dslink {
    font-size: 13px;
    width: fit-content;
  }
  .titleline {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .name {
    font-family: var(--mono);
    font-size: 18px;
    overflow-wrap: anywhere;
  }
  .status {
    color: var(--text-muted);
  }
  .closed {
    background: var(--text-muted);
    color: var(--surface);
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.05em;
    text-transform: uppercase;
    padding: 0 7px;
    border-radius: 4px;
    line-height: 18px;
  }
  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 24px;
    margin: 0;
  }
  .facts div {
    display: flex;
    gap: 6px;
    align-items: baseline;
  }
  .facts dt {
    color: var(--text-muted);
    font-size: 12px;
  }
  .facts dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
  }
  .muted {
    color: var(--text-muted);
  }
  .subtabs {
    display: flex;
    gap: 2px;
    padding: 0 16px;
    border-bottom: 1px solid var(--border);
    align-items: flex-end;
  }
  .subtabs [role='tab'] {
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    background: none;
    padding: 6px 14px;
    color: var(--text-muted);
  }
  .subtabs [role='tab']:hover {
    color: var(--text);
  }
  .subtabs [role='tab'].active {
    color: var(--text);
    border-bottom-color: var(--accent);
    font-weight: 600;
  }
  .dot {
    display: inline-block;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
    margin-left: 6px;
  }
  .spacer {
    flex: 1;
  }
  .reload {
    margin-bottom: 4px;
  }
  .panel {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  .unreachable {
    margin: 0 16px 8px;
    padding: 8px 12px;
    border: 1px solid var(--warn);
    border-radius: 6px;
    background: color-mix(in srgb, var(--warn) 10%, var(--surface));
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
    margin: 0;
  }
</style>
