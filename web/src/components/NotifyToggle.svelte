<script lang="ts">
  // The opt-in for browser notifications: a bell in the top bar that opens a small panel with the
  // switch and the permission state. The browser is asked for permission only when the switch is
  // turned on (a click). Remembered in this browser (localStorage), off by default.
  import { NOTIFY_HINT, NOTIFY_LABEL, permissionText, type PermissionState } from '../lib/notify';
  import { askPermission, readPermission } from '../lib/notifyBrowser';
  import { loadNotifyEnabled, saveNotifyEnabled } from '../lib/prefs';
  import Hint from './Hint.svelte';

  let enabled = $state(loadNotifyEnabled());
  let permission = $state<PermissionState>(readPermission());
  let asking = $state(false);

  const supported = $derived(permission !== 'unsupported');
  /** The switch shows on only when it is on and the browser still allows it. */
  const on = $derived(enabled && permission === 'granted');

  async function change(want: boolean): Promise<void> {
    if (!want) {
      enabled = false;
      saveNotifyEnabled(false);
      return;
    }
    asking = true;
    permission = readPermission();
    if (permission === 'default') permission = await askPermission();
    asking = false;
    enabled = permission === 'granted';
    saveNotifyEnabled(enabled);
  }
</script>

<details class="notify" data-testid="notify-menu" ontoggle={() => (permission = readPermission())}>
  <summary aria-label="Notifications" title="Notifications when a long action finishes" data-testid="notify-summary">
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
      <path d="M13.7 21a2 2 0 0 1-3.4 0" />
      {#if !on}<path d="M3 3l18 18" />{/if}
    </svg>
  </summary>
  <div class="panel">
    <label class="row">
      <input
        type="checkbox"
        checked={on}
        disabled={!supported || asking}
        onchange={(e) => void change(e.currentTarget.checked)}
        data-testid="notify-toggle"
      />
      <span>{NOTIFY_LABEL}</span>
    </label>
    <Hint text={NOTIFY_HINT} label="About notifications" align="end" />
    <p class="status" role="status" data-testid="notify-status" data-permission={permission}>{permissionText(permission, enabled)}</p>
  </div>
</details>

<style>
  .notify {
    position: relative;
  }
  summary {
    list-style: none;
    cursor: pointer;
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    line-height: 1.6;
  }
  summary::-webkit-details-marker {
    display: none;
  }
  .panel {
    position: absolute;
    right: 0;
    top: calc(100% + 4px);
    z-index: 30;
    width: min(320px, 90vw);
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    box-shadow: 0 4px 16px rgb(0 0 0 / 0.2);
  }
  .row {
    display: inline-flex;
    gap: 8px;
    align-items: center;
    margin-right: 6px;
  }
  .status {
    margin: 8px 0 0;
    font-size: 13px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
</style>
