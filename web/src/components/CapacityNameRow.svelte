<script lang="ts">
  // One name filter: a match kind and a text. Used by both estimates.
  import { MATCH_KINDS, type MatchKind } from '../lib/capacity';

  let {
    label,
    kind = $bindable(),
    value = $bindable(),
    testid,
    placeholder = '',
    kinds = MATCH_KINDS,
  }: {
    label: string;
    kind: MatchKind;
    value: string;
    testid: string;
    placeholder?: string;
    kinds?: ReadonlyArray<{ value: MatchKind; label: string }>;
  } = $props();
</script>

<div class="row">
  <span class="label" id={`${testid}-label`}>{label}</span>
  <select bind:value={kind} aria-label={`${label}: match kind`} data-testid={`${testid}-kind`}>
    {#each kinds as k (k.value)}<option value={k.value}>{k.label}</option>{/each}
  </select>
  <input
    type="text"
    bind:value
    {placeholder}
    aria-labelledby={`${testid}-label`}
    autocomplete="off"
    spellcheck="false"
    data-testid={`${testid}-value`}
  />
</div>

<style>
  .row {
    display: grid;
    grid-template-columns: 120px 170px minmax(200px, 420px);
    gap: 8px;
    align-items: center;
  }
  .label {
    font-size: 13px;
    color: var(--text-muted);
  }
  @media (max-width: 720px) {
    .row {
      grid-template-columns: 1fr;
    }
  }
</style>
