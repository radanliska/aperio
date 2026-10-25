<script lang="ts">
  interface Props {
    title: string;
    stage?: number;
  }
  let { title, stage }: Props = $props();
</script>

<section class="soon">
  <h2>{title}</h2>
  <p>
    Coming soon{#if stage !== undefined}&nbsp;(planned for stage {stage}){/if}.
  </p>
</section>

<style>
  .soon {
    max-width: 480px;
    margin: 64px auto;
    padding: 24px;
    text-align: center;
    background: var(--surface);
    border: 1px dashed var(--border);
    border-radius: 8px;
  }
  p {
    margin: 8px 0 0;
    color: var(--text-muted);
  }
</style>
