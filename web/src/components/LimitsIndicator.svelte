<script lang="ts">
  // "Limited access" in the top bar: shown only when something is restricted for the account (a
  // source of the cluster data was refused, figures were worked out from less, or an action was
  // refused). Opens a panel that lists what does not work and why, in Elasticsearch's own words.
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { ACTIONS, needLines, needSentence } from '../lib/access';
  import { access } from '../lib/access.svelte';
  import { SOURCES, TEXT as LIMIT_TEXT, isDerived, isLimited, isSourceId, sourceLine } from '../lib/restricted';

  let { ctx }: { ctx: ClusterContext } = $props();

  const TEXT = {
    button: 'Limited access',
    buttonLabel: 'Limited access: {count} restrictions. Show details',
    title: 'Limited access',
    intro: 'Your account may not use everything Elasticsearch offers. Everything it may use works as usual.',
    sourcesHeading: 'Data your account may not read',
    derivedHeading: 'Worked out from what you can see',
    actionsHeading: 'Actions your account may not use',
    needs: 'Needs: {sentence}',
    reasonLabel: 'Elasticsearch said:',
    actionOnIndex: '{what} (index {index})',
    close: 'Close',
    empty: 'Nothing is restricted at the moment.',
    readsHeading: 'Reads that were refused',
  } as const;

  const limits = $derived(ctx.summary?.limits);
  const denied = $derived(access.denied());
  const writes = $derived(denied.filter((d) => d.kind === 'write'));
  const reads = $derived(denied.filter((d) => d.kind === 'read'));
  const visible = $derived(isLimited(limits) || denied.length > 0);
  const count = $derived((limits?.unavailable?.length ?? 0) + (limits?.derived?.length ?? 0) + denied.length + (limits?.scope ? 1 : 0));

  let open = $state(false);
  let root = $state<HTMLElement>();
  let button = $state<HTMLButtonElement>();

  function toggle() {
    open = !open;
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape' && open) {
      open = false;
      button?.focus();
      e.stopPropagation();
    }
  }
  function onDocClick(e: MouseEvent) {
    if (open && root && e.target instanceof Node && !root.contains(e.target)) open = false;
  }
  $effect(() => {
    if (!open) return;
    document.addEventListener('click', onDocClick);
    return () => document.removeEventListener('click', onDocClick);
  });

  function actionText(a: (typeof denied)[number]): string {
    const what = ACTIONS[a.action].what;
    return a.scope ? TEXT.actionOnIndex.replace('{what}', what).replace('{index}', a.scope) : what;
  }
</script>

{#if visible}
  <div class="limits" bind:this={root} onkeydown={onKey} role="presentation">
    <button
      type="button"
      class="indicator"
      data-testid="limits-indicator"
      aria-expanded={open}
      aria-controls="limits-panel"
      aria-label={TEXT.buttonLabel.replace('{count}', String(count))}
      bind:this={button}
      onclick={toggle}
    >
      <span class="mark" aria-hidden="true">&#9888;</span>
      <span class="text">{TEXT.button}</span>
      <span class="n" aria-hidden="true">{count}</span>
    </button>
    {#if open}
      <div id="limits-panel" class="panel" role="region" aria-label={TEXT.title} data-testid="limits-panel">
        <p class="intro">{TEXT.intro}</p>

        {#if (limits?.unavailable?.length ?? 0) > 0}
          <h2>{TEXT.sourcesHeading}</h2>
          <ul data-testid="limits-sources">
            {#each limits?.unavailable ?? [] as u (u.source)}
              <li data-source={u.source}>
                <strong>{sourceLine(u)}</strong>
                {#if isSourceId(u.source)}
                  <span class="effect">{SOURCES[u.source].effect}</span>
                  <span class="need">{TEXT.needs.replace('{sentence}', needSentence(SOURCES[u.source].need, SOURCES[u.source].ror))}</span>
                {/if}
                <span class="said"><em>{TEXT.reasonLabel}</em> <q>{u.message}</q></span>
              </li>
            {/each}
          </ul>
        {/if}

        {#if (limits?.derived?.length ?? 0) > 0 || limits?.scope}
          <h2>{TEXT.derivedHeading}</h2>
          <ul data-testid="limits-derived">
            {#if isDerived(limits, 'nodes')}<li>{LIMIT_TEXT.nodesDerived}</li>{/if}
            {#if isDerived(limits, 'health')}<li>{LIMIT_TEXT.healthDerived}</li>{/if}
            {#if limits?.scope}<li>{LIMIT_TEXT.scope}</li>{/if}
          </ul>
        {/if}

        {#if writes.length > 0}
          <h2>{TEXT.actionsHeading}</h2>
          <ul data-testid="limits-actions">
            {#each writes as a (a.key)}
              <li data-action={a.action}>
                <strong>{actionText(a)}</strong>
                <span class="said">{a.reason}</span>
                {#if a.source === 'refusal'}
                  <span class="need">{#each needLines(a.action) as line (line)}<span class="line">{line}</span>{/each}</span>
                {/if}
              </li>
            {/each}
          </ul>
        {/if}

        {#if reads.length > 0}
          <h2>{TEXT.readsHeading}</h2>
          <ul data-testid="limits-reads">
            {#each reads as a (a.key)}
              <li data-action={a.action}>
                <strong>{a.path ? `/${a.path}` : actionText(a)}</strong>
                <span class="said">{a.reason}</span>
                {#if a.source === 'refusal'}
                  <span class="need">{#each needLines(a.action) as line (line)}<span class="line">{line}</span>{/each}</span>
                {/if}
              </li>
            {/each}
          </ul>
        {/if}

        <p class="foot">{LIMIT_TEXT.noSignOut}</p>
        <button type="button" class="close" onclick={() => { open = false; button?.focus(); }}>{TEXT.close}</button>
      </div>
    {/if}
  </div>
{/if}

<style>
  .limits {
    position: relative;
  }
  .indicator {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    border: 1px solid var(--warn);
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    color: var(--text);
    border-radius: 14px;
    padding: 2px 10px;
    font-size: 12px;
  }
  .indicator:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .mark {
    color: var(--warn-text);
  }
  .n {
    min-width: 1.4em;
    text-align: center;
    border-radius: 9px;
    background: var(--warn);
    color: #1c1e21;
    font-weight: 600;
    font-size: 11px;
    padding: 0 4px;
  }
  .panel {
    position: absolute;
    z-index: 60;
    right: 0;
    top: calc(100% + 6px);
    width: min(520px, calc(100vw - 16px));
    max-height: min(70vh, 640px);
    overflow: auto;
    padding: 12px 14px;
    background: var(--surface);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
    font-size: 13px;
  }
  h2 {
    margin: 12px 0 4px;
    font-size: 13px;
    color: var(--text-muted);
    text-transform: none;
  }
  .intro {
    margin: 0;
  }
  ul {
    margin: 0;
    padding-left: 18px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  li {
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow-wrap: anywhere;
  }
  .need .line {
    display: block;
  }
  .effect,
  .need {
    color: var(--text-muted);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .said q {
    font-family: var(--mono);
    font-size: 12px;
  }
  .foot {
    margin: 12px 0 8px;
    color: var(--text-muted);
  }
  @media (max-width: 600px) {
    .text {
      display: none;
    }
    .panel {
      position: fixed;
      left: 8px;
      right: 8px;
      top: 52px;
      width: auto;
    }
  }
</style>
