<script lang="ts">
  // The second-level navigation of a screen that is split into sections: links (so a section has its
  // own URL and the back button works), `aria-current` on the open one, the same look as the
  // sub-navs of Performance and ILM. Wraps onto a second line at 320 px.
  interface Tab {
    id: string;
    label: string;
    href: string;
  }
  interface Props {
    label: string;
    tabs: readonly Tab[];
    current: string;
    /** `data-testid` of a link is `<testid>-<id>`. */
    testid: string;
    onpick?: (id: string) => void;
  }

  let { label, tabs, current, testid, onpick }: Props = $props();
</script>

<nav class="subtabs" aria-label={label} data-testid="{testid}-nav">
  {#each tabs as t (t.id)}
    <a
      href={t.href}
      class:active={current === t.id}
      aria-current={current === t.id ? 'page' : undefined}
      data-testid="{testid}-{t.id}"
      onclick={() => onpick?.(t.id)}>{t.label}</a
    >
  {/each}
</nav>

<style>
  .subtabs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    padding: 6px 16px 0;
    border-bottom: 1px solid var(--border);
  }
  .subtabs a {
    padding: 4px 14px;
    border: 1px solid transparent;
    border-bottom: none;
    border-radius: 6px 6px 0 0;
    color: var(--text-muted);
    text-decoration: none;
    margin-bottom: -1px;
  }
  .subtabs a:hover {
    color: var(--text);
  }
  .subtabs a.active {
    color: var(--text);
    font-weight: 600;
    background: var(--bg);
    border-color: var(--border);
    border-bottom: 1px solid var(--bg);
  }
  .subtabs a:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  @media (max-width: 700px) {
    .subtabs {
      padding: 6px 8px 0;
    }
  }
</style>
