<script lang="ts">
  import { access } from '../lib/access.svelte';
  import type { ActionId } from '../lib/access';
  import { ApiError } from '../lib/api';
  import { esReason } from '../lib/units';
  import AccessReason from './AccessReason.svelte';
  import { indexKeyHint, maskingPersistent, shadowedByTransient, type Change, type ClusterTarget } from '../lib/settingsedit.svelte';

  interface Props {
    scope: 'index' | 'cluster';
    /** Index name or cluster name, shown in the title. */
    entity: string;
    changes: Change[];
    /** Cluster scope: where the changes are written. */
    target?: ClusterTarget;
    /** Persistent settings (cluster scope): a transient change to such a key masks the value. */
    persistent?: Record<string, unknown>;
    /** Transient settings (cluster scope): a persistent change to such a key has no effect. */
    transient?: Record<string, unknown>;
    /** Keys that are not known to be dynamic (the user chose to try anyway): ES will probably refuse them. */
    unverified?: string[];
    applying: boolean;
    error: unknown;
    onconfirm: () => void;
    oncancel: () => void;
  }

  let {
    scope,
    entity,
    changes,
    target = 'persistent',
    persistent = {},
    transient = {},
    unverified = [],
    applying,
    error,
    onconfirm,
    oncancel,
  }: Props = $props();

  let dialog = $state<HTMLDialogElement>();
  let understood = $state(false);

  $effect(() => {
    const d = dialog;
    if (!d) return;
    if (!d.open) d.showModal();
    return () => {
      if (d.open) d.close();
    };
  });

  // An index change needs the index privilege for this index; a cluster change the cluster privilege.
  const action = $derived<ActionId>(scope === 'index' ? 'index.settings' : 'settings.write');
  const gateScope = $derived(scope === 'index' ? entity : undefined);
  const gate = $derived(access.gate(action, gateScope, 'review'));

  const needsAck = $derived(scope === 'cluster');
  const hints = $derived(
    scope === 'index'
      ? changes
          .map((c) => ({ key: c.key, hint: indexKeyHint(c.key) }))
          .filter((h): h is { key: string; hint: NonNullable<ReturnType<typeof indexKeyHint>> } => h.hint !== null)
      : [],
  );
  const shadowed = $derived(scope === 'cluster' && target === 'persistent' ? shadowedByTransient(changes, transient) : []);
  const masking = $derived(scope === 'cluster' && target === 'transient' ? maskingPersistent(changes, persistent) : []);
  const canApply = $derived(!gate.disabled && !applying && changes.length > 0 && (!needsAck || understood));

  const errorTitle = $derived.by(() => {
    if (!(error instanceof ApiError)) return 'The change failed';
    if (error.kind === 'forbidden') return 'Insufficient permissions';
    if (error.kind === 'network') return 'Cannot reach the server';
    return 'Elasticsearch rejected the change';
  });
  const reason = $derived(esReason(error));
  // The server message usually embeds the ES reason; show it separately only when it adds something.
  const message = $derived(error instanceof Error ? error.message : 'Unexpected error.');
  const showMessage = $derived(reason === null || !message.includes(reason));
  const kindLabel = { add: 'new', modify: 'changed', reset: 'reset' } as const;
</script>

<dialog
  bind:this={dialog}
  class="review"
  aria-labelledby="review-title"
  oncancel={(e) => {
    e.preventDefault();
    if (!applying) oncancel();
  }}
>
  <form
    method="dialog"
    onsubmit={(e) => {
      e.preventDefault();
      if (canApply) onconfirm();
    }}
  >
    <h2 id="review-title">
      Review {changes.length} {changes.length === 1 ? 'change' : 'changes'} to
      {scope === 'index' ? 'index' : 'cluster'} <code>{entity}</code>
      {#if scope === 'cluster'}<span class="target {target}" data-testid="review-target">{target}</span>{/if}
    </h2>

    <ul class="changes" aria-label="Changes">
      {#each changes as c (c.key)}
        <li class="change {c.kind}">
          <span class="badge-kind">{kindLabel[c.kind]}</span>
          <code class="key">{c.key}</code>
          <span class="diff">
            {#if c.old !== null}<del>{c.old}</del>{:else}<span class="unset">not set</span>{/if}
            <span class="arrow" aria-hidden="true">&rarr;</span>
            {#if c.new !== null}<ins>{c.new}</ins>{:else}<span class="unset">default</span>{/if}
          </span>
        </li>
      {/each}
    </ul>

    <div class="notes">
      {#if scope === 'index'}
        <p>
          Only <strong>dynamic</strong> settings can be changed on an existing index. Elasticsearch rejects the others
          and applies none of these changes; its reason is shown here.
        </p>
      {:else if target === 'persistent'}
        <p>
          This changes the <strong>persistent cluster settings</strong>. The change is cluster-wide and takes effect
          at once on every node.
        </p>
      {:else}
        <p class="warn" data-testid="transient-warning">
          This changes the <strong>transient cluster settings</strong>. Elastic no longer recommends transient settings:
          they can clear unexpectedly (for example on a full cluster restart) and they take precedence over persistent
          values, which they can mask. Use persistent settings unless you need a short-lived override.
        </p>
      {/if}
      {#each unverified as k (k)}
        <p class="hint" data-testid="unverified-note"><code>{k}</code> is not known to be dynamic. Elasticsearch will probably refuse it and apply none of these changes; its reason is shown here.</p>
      {/each}
      {#each masking as k (k)}
        <p class="hint" data-testid="masking-note"><code>{k}</code> is also set in the persistent settings: the transient value takes precedence and masks it until it is removed or lost.</p>
      {/each}
      {#each hints as h (h.key)}
        <p class="hint"><code>{h.key}</code>: {h.hint.text}</p>
      {/each}
      {#each shadowed as k (k)}
        <p class="hint" data-testid="shadow-note"><code>{k}</code> is also set in the transient settings, which take precedence: this change will have no visible effect until the transient value is removed.</p>
      {/each}
    </div>

    {#if error}
      <div class="error" role="alert">
        <strong>{errorTitle}</strong>
        {#if showMessage}<span>{message}</span>{/if}
        {#if reason}<pre class="es">{reason}</pre>{/if}
        {#if error instanceof ApiError && error.es?.privilege}
          <span>Missing privilege: <code>{error.es.privilege}</code></span>
        {/if}
        <span class="muted">Nothing was changed.</span>
      </div>
    {/if}

    {#if needsAck}
      <label class="ack">
        <input type="checkbox" bind:checked={understood} disabled={applying} />
        I understand that this changes the cluster-wide {target} settings of <code>{entity}</code>.
      </label>
    {/if}

    <div class="actions">
      <button type="button" onclick={oncancel} disabled={applying}>Cancel</button>
      <AccessReason {action} scope={gateScope} suffix="review" align="end" />
      <button type="submit" class="primary" disabled={!canApply} aria-describedby={gate.describedby} title={gate.reason}>
        {applying ? 'Applying…' : `Apply ${changes.length === 1 ? 'change' : 'changes'}`}
      </button>
    </div>
  </form>
</dialog>

<style>
  .review {
    width: min(720px, calc(100vw - 32px));
    max-height: calc(100vh - 48px);
    padding: 0;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 12px 40px rgb(0 0 0 / 35%);
  }
  .review::backdrop {
    background: rgb(0 0 0 / 45%);
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 16px 20px;
    max-height: calc(100vh - 50px);
    overflow: auto;
  }
  h2 {
    font-size: 16px;
    overflow-wrap: anywhere;
  }
  code {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .changes {
    list-style: none;
    margin: 0;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: 6px;
    max-height: 260px;
    overflow: auto;
  }
  .change {
    display: grid;
    grid-template-columns: 64px minmax(0, 1fr);
    gap: 2px 10px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--row-border);
    align-items: baseline;
  }
  .change:last-child {
    border-bottom: none;
  }
  .badge-kind {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
  }
  .reset .badge-kind {
    color: var(--warn-text);
  }
  .key {
    overflow-wrap: anywhere;
    font-weight: 600;
  }
  .diff {
    grid-column: 2;
    font-family: var(--mono);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
  del {
    color: var(--error);
    text-decoration-thickness: 1px;
  }
  ins {
    color: var(--ok-text);
    text-decoration: none;
    font-weight: 600;
  }
  .unset {
    color: var(--text-muted);
    font-style: italic;
  }
  .arrow {
    margin: 0 6px;
    color: var(--text-muted);
  }
  .notes p {
    margin: 0 0 6px;
  }
  .hint,
  .warn {
    color: var(--warn-text);
  }
  .warn {
    padding: 8px 10px;
    border: 1px solid var(--warn-text);
    border-radius: 6px;
    background: color-mix(in srgb, var(--warn-text) 10%, var(--surface));
  }
  .target {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    border: 1px solid var(--border);
    border-radius: 9px;
    padding: 0 8px;
    margin-left: 6px;
    vertical-align: middle;
    color: var(--text-muted);
  }
  .target.transient {
    border-color: var(--warn-text);
    color: var(--warn-text);
  }
  .error {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px 12px;
    border: 1px solid var(--error);
    border-radius: 6px;
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
  }
  .error strong {
    color: var(--error);
  }
  .es {
    margin: 0;
    padding: 6px 8px;
    background: var(--surface-2);
    border-radius: 4px;
    font-family: var(--mono);
    font-size: 12px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--text-muted);
  }
  .ack {
    display: flex;
    gap: 8px;
    align-items: flex-start;
  }
  .ack input {
    margin-top: 3px;
    flex: none;
  }
  .actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
