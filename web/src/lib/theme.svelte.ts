/**
 * The color theme store. The effective theme is written to `<html data-theme="light|dark">`, which
 * every CSS variable, the density map canvas, and the code editor key off (`themeDom.ts`).
 * `system` resolves through `prefers-color-scheme` and follows its changes.
 */
import type { UiSettings } from '../api-types/UiSettings';
import { request } from './api';
import { storage } from './storage';
import {
  THEME_DEFAULT_KEY,
  THEME_KEY,
  effectiveChoice,
  parseTheme,
  resolveTheme,
  type ResolvedTheme,
  type ThemeChoice,
} from './theme';

class ThemeStore {
  /** The user's own choice; null until they pick one. */
  userChoice = $state<ThemeChoice | null>(parseTheme(storage.get(THEME_KEY)));
  /** `ui.theme` of the server, as last seen. */
  serverDefault = $state<ThemeChoice>(parseTheme(storage.get(THEME_DEFAULT_KEY)) ?? 'system');
  private osDark = $state(false);
  private mq: MediaQueryList | undefined;

  /** What the switch shows. */
  get choice(): ThemeChoice {
    return effectiveChoice(this.userChoice, this.serverDefault);
  }

  get resolved(): ResolvedTheme {
    return resolveTheme(this.choice, this.osDark);
  }

  /** Starts following the OS setting and applies the theme. Call once at start-up. */
  start(): void {
    try {
      this.mq = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: dark)') : undefined;
    } catch {
      this.mq = undefined;
    }
    this.osDark = this.mq?.matches === true;
    this.mq?.addEventListener('change', (e) => {
      this.osDark = e.matches;
      this.apply();
    });
    this.apply();
  }

  /** The user picks a theme; it is kept in this browser only. */
  setChoice(choice: ThemeChoice): void {
    this.userChoice = choice;
    storage.set(THEME_KEY, choice);
    this.apply();
  }

  /** Learns `ui.theme` from the server (public, works before the login). A failure changes nothing. */
  async loadServerDefault(): Promise<void> {
    try {
      const ui = await request<UiSettings>('api/ui', { noAuthRedirect: true });
      const theme = parseTheme(ui.theme);
      if (!theme) return;
      this.serverDefault = theme;
      storage.set(THEME_DEFAULT_KEY, theme);
      this.apply();
    } catch {
      // keep the cached default
    }
  }

  private apply(): void {
    if (typeof document !== 'undefined') document.documentElement.setAttribute('data-theme', this.resolved);
  }
}

export const theme = new ThemeStore();
