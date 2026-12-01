<script lang="ts">
  // An explanation for data the account may not read: a note above a screen that still works
  // (`panel` off) or a panel that stands in for a screen that cannot (`panel` on). It names the
  // refused path, quotes Elasticsearch, and says what would grant the access.
  import type { Unavailable } from '../api-types/Unavailable';
  import { needSentence } from '../lib/access';
  import { SOURCES, isSourceId, sourceLine } from '../lib/restricted';

  const TEXT = {
    said: 'Elasticsearch said:',
    needs: 'Needs: {sentence}',
    other: 'Everything else your account may use keeps working.',
  } as const;

  let {
    text,
    refusal,
    panel = false,
    testid = 'restricted-note',
  }: {
    /** The sentence that says what is missing. */
    text: string;
    refusal?: Unavailable | undefined;
    /** Stands in for the whole screen (centered, with more room). */
    panel?: boolean;
    testid?: string;
  } = $props();
</script>

<div class="note" class:panel role={panel ? 'region' : 'note'} aria-label={panel ? text : undefined} data-testid={testid}>
  <strong>{text}</strong>
  {#if refusal}
    <span class="line">{sourceLine(refusal)}</span>
    <span class="line"><em>{TEXT.said}</em> <q>{refusal.message}</q></span>
    {#if isSourceId(refusal.source)}
      <span class="line muted">{TEXT.needs.replace('{sentence}', needSentence(SOURCES[refusal.source].need, SOURCES[refusal.source].ror))}</span>
    {/if}
  {/if}
  {#if panel}<span class="line muted">{TEXT.other}</span>{/if}
</div>

<style>
  .note {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 8px 16px;
    padding: 8px 12px;
    border: 1px solid var(--warn);
    border-radius: 6px;
    background: color-mix(in srgb, var(--warn) 10%, var(--surface));
    color: var(--text);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .note.panel {
    align-self: center;
    max-width: 640px;
    margin: 32px 16px;
    padding: 16px 20px;
  }
  .muted {
    color: var(--text-muted);
  }
  q {
    font-family: var(--mono);
    font-size: 12px;
  }
</style>
