<script lang="ts">
  // The loading state of a read with no measurable parts: the Aperio mark pulsing, the text and the
  // elapsed seconds (measured here). Never a percentage. Mount it only while the work runs.
  import ElapsedProgress from './ElapsedProgress.svelte';

  interface Props {
    /** What is being loaded, for example `Loading the thread pools…`. */
    text: string;
    variant?: 'mark' | 'mark-lg';
  }

  let { text, variant = 'mark' }: Props = $props();
  const label = $derived(`Progress: ${text.replace(/(…|\.\.\.)$/, '')}`);
</script>

<ElapsedProgress {text} {label} {variant} />
