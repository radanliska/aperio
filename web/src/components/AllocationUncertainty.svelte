<script lang="ts">
  // The certainty badge of an allocation finding: the shared badge with the allocation meaning of the levels.
  import type { Uncertainty } from '../api-types/Uncertainty';
  import { UNCERTAINTY_HELP } from '../lib/allocadvice';
  import UncertaintyBadge from './UncertaintyBadge.svelte';

  let { level }: { level: Uncertainty } = $props();
</script>

<UncertaintyBadge {level} help={UNCERTAINTY_HELP} testid="alloc-certainty" />
