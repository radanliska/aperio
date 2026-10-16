<script lang="ts">
  import type { ClusterContext } from '../lib/cluster.svelte';
  import DiagnosticsPanel from './DiagnosticsPanel.svelte';

  /** The Diagnostics screen as a cluster tab: the same panel as `#/diagnostics`; debug mode belongs to the server, not to the cluster. */
  let { ctx: _ctx }: { ctx: ClusterContext; arg?: string } = $props();
</script>

<DiagnosticsPanel />
