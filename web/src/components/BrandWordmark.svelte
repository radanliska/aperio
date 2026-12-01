<!-- The full Aperio logo (icon and name). Light theme: SVG. Dark theme: PNG with a 2x source.
     The dark rasters are lazy-loaded only while the dark variant is displayed, so a light
     theme never downloads them. -->
<script lang="ts">
  let { width = 200 }: { width?: number } = $props();
  const height = $derived(Math.round((width * 512) / 1581));
</script>

<img class="wm light" src="./logo-wordmark.svg" alt="Aperio" {width} {height} />
<img
  class="wm dark"
  src="./logo-wordmark-on-dark.png"
  srcset="./logo-wordmark-on-dark.png 1x, ./logo-wordmark-on-dark@2x.png 2x"
  alt="Aperio"
  loading="lazy"
  {width}
  {height}
/>

<style>
  .wm {
    display: block;
    max-width: 100%;
    height: auto;
  }
  .dark {
    display: none;
  }
  :global(:root[data-theme='dark']) .light {
    display: none;
  }
  :global(:root[data-theme='dark']) .dark {
    display: block;
  }
</style>
