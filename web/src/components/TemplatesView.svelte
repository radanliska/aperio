<script lang="ts">
  import { router } from '../lib/router.svelte';
  // The Templates screen: the three kinds as sub-tabs (composable, component, legacy), a list per kind, and the
  // editor for one template. Every write opens a review of the exact request first.
  import { untrack } from 'svelte';
  import type { TemplateRow } from '../api-types/TemplateRow';
  import { access } from '../lib/access.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { emptyQuery, KINDS, type StarterKind, type TemplateKind, type TemplateListQuery } from '../lib/templates';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';
  import TemplateDelete from './TemplateDelete.svelte';
  import TemplateEditor, { type EditorMode } from './TemplateEditor.svelte';
  import TemplateTable from './TemplateTable.svelte';

  const TEXT = {
    intro:
      'Index templates decide the settings, mappings, and aliases of a new index (or data stream) from its name. A composable template can be built from reusable component templates. Legacy templates are the old format, shown read-only. Every change opens a review of the exact request first.',
    introLabel: 'About templates',
    tabs: {
      label: 'Template kinds',
      composable: 'Composable',
      component: 'Component',
      legacy: 'Legacy',
    },
    createComposable: 'Create template',
    createDataStream: 'Create data stream template',
    createComponent: 'Create component template',
    refresh: 'Refresh',
    saved: (name: string) => `Saved ${name}.`,
    deleted: (name: string) => `Deleted ${name}.`,
    dismiss: 'Dismiss',
    discardTitle: 'Discard your changes?',
    discardBody: 'The template in the editor has changes that were not saved. Leaving the editor discards them.',
    discard: 'Discard changes',
    keepEditing: 'Keep editing',
  };

  type Screen =
    | { view: 'list' }
    | { view: 'editor'; kind: TemplateKind; name: string; mode: EditorMode; starter?: StarterKind; key: number };

  let { ctx, arg }: { ctx: ClusterContext; arg?: string } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  let tab = $state<TemplateKind>('composable');
  let queries = $state<Record<TemplateKind, TemplateListQuery>>({
    composable: emptyQuery(),
    component: emptyQuery(),
    legacy: emptyQuery(),
  });
  // A `?q=<name>` in the route (a link from the data stream table) filters the composable templates to that name.
  const routeQ = (): string => {
    const r = router.route;
    return r.name === 'cluster' && r.tab === 'templates' ? (r.q ?? '') : '';
  };
  let lastRouteQ = untrack(routeQ);
  if (lastRouteQ) queries.composable.q = lastRouteQ;
  $effect(() => {
    const q = routeQ();
    untrack(() => {
      if (q !== lastRouteQ) {
        lastRouteQ = q;
        if (q) {
          queries.composable.q = q;
          tab = 'composable';
        }
      }
    });
  });
  // Creating (and, in the list, editing and deleting) needs one cluster privilege: one reason for all.
  const gate = $derived(access.gate('templates.write'));

  let screen = $state<Screen>({ view: 'list' });
  let deleting = $state<{ kind: TemplateKind; row: TemplateRow } | null>(null);
  let refreshKey = $state(0);
  let notice = $state('');
  let dirty = $state(false);
  let pending = $state<(() => void) | null>(null);
  let opened = 0;

  // `#/c/<id>/templates/<composable|component>:<name>` opens that template in the editor (links from other screens).
  untrack(() => {
    const at = arg?.indexOf(':') ?? -1;
    const kind = arg?.slice(0, at);
    const name = arg?.slice(at + 1);
    if (arg && at > 0 && name && (kind === 'composable' || kind === 'component')) open(kind, name, 'edit');
  });

  function open(kind: TemplateKind, name: string, mode: EditorMode, starter?: StarterKind) {
    notice = '';
    opened += 1;
    dirty = false;
    tab = kind;
    screen = { view: 'editor', kind, name, mode, starter, key: opened };
  }

  /** Runs `action` at once, or after the user agreed to drop unsaved changes in the editor. */
  function guarded(action: () => void) {
    if (screen.view === 'editor' && dirty) pending = action;
    else action();
  }

  function toList() {
    dirty = false;
    screen = { view: 'list' };
  }

  function saved(name: string) {
    notice = TEXT.saved(name);
    refreshKey += 1;
    toList();
  }

  function deletedOne(name: string) {
    notice = TEXT.deleted(name);
    deleting = null;
    refreshKey += 1;
  }

  function onTabKey(e: KeyboardEvent) {
    const at = KINDS.indexOf(tab);
    let next = at;
    if (e.key === 'ArrowRight') next = (at + 1) % KINDS.length;
    else if (e.key === 'ArrowLeft') next = (at + KINDS.length - 1) % KINDS.length;
    else if (e.key === 'Home') next = 0;
    else if (e.key === 'End') next = KINDS.length - 1;
    else return;
    e.preventDefault();
    tab = KINDS[next]!;
    document.getElementById(`tpl-tab-${tab}`)?.focus();
  }
</script>

<div class="view" data-testid="tpl-view-root">
  {#if screen.view === 'list'}
    <div class="toolbar">
      <div class="tabs" role="tablist" aria-label={TEXT.tabs.label} tabindex="-1" onkeydown={onTabKey}>
        {#each KINDS as k (k)}
          <button
            type="button"
            role="tab"
            id="tpl-tab-{k}"
            class="tab"
            aria-selected={tab === k}
            tabindex={tab === k ? 0 : -1}
            onclick={() => (tab = k)}
            data-testid="tpl-tab-{k}"
          >
            {TEXT.tabs[k]}
          </button>
        {/each}
      </div>
      {#if tab === 'composable'}
        <button
          type="button"
          class="primary"
          disabled={gate.disabled}
          aria-describedby={gate.describedby}
          title={gate.reason}
          onclick={() => open('composable', '', 'create', 'composable')}
          data-testid="tpl-create"
        >
          {TEXT.createComposable}
        </button>
        <button
          type="button"
          disabled={gate.disabled}
          aria-describedby={gate.describedby}
          title={gate.reason}
          onclick={() => open('composable', '', 'create', 'datastream')}
          data-testid="tpl-create-ds"
        >
          {TEXT.createDataStream}
        </button>
        <AccessReason action="templates.write" />
      {:else if tab === 'component'}
        <button
          type="button"
          class="primary"
          disabled={gate.disabled}
          aria-describedby={gate.describedby}
          title={gate.reason}
          onclick={() => open('component', '', 'create', 'component')}
          data-testid="tpl-create"
        >
          {TEXT.createComponent}
        </button>
        <AccessReason action="templates.write" />
      {/if}
      <button type="button" onclick={() => { refreshKey += 1; void ctx.refreshNow(); }}>{TEXT.refresh}</button>
      <Hint text={TEXT.intro} label={TEXT.introLabel} />
    </div>

    {#if notice}
      <div class="notice" role="status" data-testid="tpl-notice">
        <span>{notice}</span>
        <button type="button" class="link" onclick={() => (notice = '')}>{TEXT.dismiss}</button>
      </div>
    {/if}

    {#key tab}
      <div class="panel" role="tabpanel" aria-labelledby="tpl-tab-{tab}" data-testid="tpl-panel-{tab}">
        <TemplateTable
          {ctx}
          kind={tab}
          bind:query={queries[tab]}
          {refreshKey}
          onview={(name) => open(tab, name, 'view')}
          onedit={(name) => open(tab, name, 'edit')}
          onclone={(name) => open(tab, name, 'clone')}
          ondelete={(row) => (deleting = { kind: tab, row })}
        />
      </div>
    {/key}
  {:else}
    {#key screen.key}
      <TemplateEditor
        {ctx}
        kind={screen.kind}
        name={screen.name}
        mode={screen.mode}
        starter={screen.starter}
        bind:dirty
        onclose={() => guarded(toList)}
        onsaved={saved}
        onopen={(kind, name) => guarded(() => open(kind, name, 'view'))}
      />
    {/key}
  {/if}
</div>

{#if deleting}
  <TemplateDelete {apiBase} kind={deleting.kind} row={deleting.row} ondeleted={deletedOne} oncancel={() => (deleting = null)} />
{/if}

{#if pending}
  <ConfirmDialog
    title={TEXT.discardTitle}
    tone="warn"
    confirmLabel={TEXT.discard}
    cancelLabel={TEXT.keepEditing}
    onconfirm={() => {
      const action = pending;
      pending = null;
      action?.();
    }}
    oncancel={() => (pending = null)}
  >
    <p class="plain">{TEXT.discardBody}</p>
  </ConfirmDialog>
{/if}

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .panel {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .tabs {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  .tab {
    border: none;
    border-radius: 0;
    background: var(--surface);
    padding: 5px 14px;
  }
  .tab + .tab {
    border-left: 1px solid var(--border);
  }
  .tab[aria-selected='true'] {
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .tab:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .notice {
    padding: 6px 16px;
    display: flex;
    gap: 12px;
    align-items: center;
    background: color-mix(in srgb, var(--ok, #2e7d32) 14%, var(--surface));
    border-top: 1px solid var(--ok, #2e7d32);
    border-bottom: 1px solid var(--ok, #2e7d32);
  }
  .link {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .plain {
    margin: 0;
  }
</style>
