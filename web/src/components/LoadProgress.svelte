<script lang="ts">
  // The loading state of a slow read: the progress indicator fed by a `WorkLoad` (real server
  // reports). Determinate when the server knows the total of the phase, indeterminate (phase name
  // and elapsed seconds) when it does not or has not reported yet.
  import type { WorkLoad } from '../lib/workprogress.svelte';
  import ProgressBar from './ProgressBar.svelte';

  interface Props {
    load: WorkLoad;
    /** Accessible name, for example "Progress of the force merge advice". */
    label: string;
    /** The text before the server has reported a phase. */
    fallback: string;
    variant?: 'mark' | 'mark-lg';
  }

  let { load, label, fallback, variant = 'mark-lg' }: Props = $props();
  const percent = $derived(load.percent);
</script>

<div class="load" role="status" data-testid="load-progress">
  <ProgressBar
    value={percent}
    indeterminate={percent === null}
    {label}
    {variant}
    text={load.update?.phase || fallback}
    detail={load.update?.detail ?? ''}
    elapsedSec={load.elapsedSec}
  />
</div>

<style>
  .load {
    padding: 12px 0;
    max-width: 100%;
  }
</style>
