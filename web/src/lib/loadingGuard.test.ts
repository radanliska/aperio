import { describe, expect, it } from 'vitest';

// A loading state shows the shared Aperio-mark indicator (`Loading`, `LoadProgress`, `ElapsedProgress`
// or `ProgressBar`), never a bare "Loading..." text. This fails when a new bare text is added.
const files = import.meta.glob(['../components/*.svelte', '../App.svelte'], { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
const INDICATORS = /import (Loading|LoadProgress|ElapsedProgress|ProgressBar) from/;

describe('loading states', () => {
  it('finds the components', () => {
    expect(Object.keys(files).length).toBeGreaterThan(100);
  });

  it('has no bare "Loading" text in markup', () => {
    const bad: string[] = [];
    for (const [path, src] of Object.entries(files)) {
      if (path.endsWith('/Loading.svelte')) continue;
      const markup = src.replace(/<script[\s\S]*?<\/script>/g, '').replace(/<style[\s\S]*?<\/style>/g, '');
      // Static text, or a text expression, that starts with "Loading" outside an attribute.
      if (/>\s*Loading\b[^<]*</.test(markup) || /\?\s*['"`]Loading\b/.test(markup)) bad.push(path);
    }
    expect(bad).toEqual([]);
  });

  it('renders no loading text constant as plain markup (use the indicator with that text)', () => {
    const bad: string[] = [];
    for (const [path, src] of Object.entries(files)) {
      if (path.endsWith('/Loading.svelte')) continue;
      const markup = src.replace(/<script[\s\S]*?<\/script>/g, '').replace(/<style[\s\S]*?<\/style>/g, '');
      if (/>\s*\{[A-Za-z.]*\.(\w*[lL]oading|idle)\}\s*</.test(markup)) bad.push(path);
    }
    expect(bad).toEqual([]);
  });

  it('shows the indicator wherever a component has a "Loading" string', () => {
    const bad: string[] = [];
    for (const [path, src] of Object.entries(files)) {
      if (path.endsWith('/Loading.svelte')) continue;
      if (/['"`]Loading\b/.test(src) && !INDICATORS.test(src)) bad.push(path);
    }
    expect(bad).toEqual([]);
  });
});
