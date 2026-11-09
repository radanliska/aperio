/**
 * Pure logic of the color theme. The user's choice (`system`, `light`, `dark`) lives in
 * localStorage only; the server's `[ui] theme` is the default for a browser without a choice.
 * `public/theme-init.js` repeats `effectiveChoice` and `resolveTheme` in plain JS to set
 * `data-theme` before the first paint: keep the two in step (and the two storage keys).
 */

export type ThemeChoice = 'system' | 'light' | 'dark';
export type ResolvedTheme = 'light' | 'dark';

/** The user's own choice. */
export const THEME_KEY = 'ap.theme';
/** The last server default this browser saw, so the next load starts in the right theme. */
export const THEME_DEFAULT_KEY = 'ap.theme.default';

export const THEME_CHOICES: ReadonlyArray<{ id: ThemeChoice; label: string }> = [
  { id: 'system', label: 'System' },
  { id: 'light', label: 'Light' },
  { id: 'dark', label: 'Dark' },
];

export function parseTheme(value: unknown): ThemeChoice | null {
  return value === 'system' || value === 'light' || value === 'dark' ? value : null;
}

/** The user's choice when there is one, else the server default. */
export function effectiveChoice(user: ThemeChoice | null, serverDefault: ThemeChoice): ThemeChoice {
  return user ?? serverDefault;
}

/** `system` follows the operating system. */
export function resolveTheme(choice: ThemeChoice, prefersDark: boolean): ResolvedTheme {
  return choice === 'system' ? (prefersDark ? 'dark' : 'light') : choice;
}
