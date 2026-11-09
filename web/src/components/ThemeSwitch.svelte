<script lang="ts">
  import { THEME_CHOICES, parseTheme } from '../lib/theme';
  import { theme } from '../lib/theme.svelte';
</script>

<label class="theme">
  <span class="sr">Theme</span>
  <select
    aria-label="Theme"
    data-testid="theme-switch"
    title="Color theme (kept in this browser)"
    value={theme.choice}
    onchange={(e) => {
      const c = parseTheme(e.currentTarget.value);
      if (c) theme.setChoice(c);
    }}
  >
    {#each THEME_CHOICES as c (c.id)}
      <option value={c.id}>{c.id === 'system' ? 'Theme: System' : c.label}</option>
    {/each}
  </select>
</label>

<style>
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
