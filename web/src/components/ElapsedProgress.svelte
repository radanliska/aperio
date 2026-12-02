<script lang="ts">
  // The indeterminate progress indicator for work that is one long call (or a few) with no
  // measurable parts and whose server answer is a plain JSON (a POST): the phase name and the
  // elapsed seconds (measured here), never a percentage. Mount it only while the work runs.
  import { onMount } from 'svelte';
  import ProgressBar from './ProgressBar.svelte';

  interface Props {
    /** What is going on, for example `Reading the index statistics and working out the move`. */
    text: string;
    label: string;
    variant?: 'mark' | 'mark-lg';
  }

  let { text, label, variant = 'mark' }: Props = $props();
  let elapsedSec = $state(0);

  onMount(() => {
    const began = performance.now();
    const timer = setInterval(() => {
      elapsedSec = Math.floor((performance.now() - began) / 1000);
    }, 1000);
    return () => clearInterval(timer);
  });
</script>

<span class="elapsed" role="status" data-testid="elapsed-progress">
  <ProgressBar value={null} indeterminate {variant} {label} {text} {elapsedSec} />
</span>

<style>
  .elapsed {
    display: inline-block;
    max-width: 100%;
  }
</style>
