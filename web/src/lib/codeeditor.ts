/**
 * CodeMirror 6 glue for `JsonEditor.svelte`. This module is the ONLY place that imports
 * CodeMirror, and `JsonEditor` loads it with a dynamic `import()`, so Vite puts all of it (about
 * 250 KB raw) into its own chunk that is fetched when an editor is first shown, never with the
 * main bundle.
 *
 * Everything is themed through the app's CSS variables (`--surface`, `--text`, `--accent`,
 * `--syn-*` in app.css), so light and dark follow the app theme (`data-theme`) with no reconfiguration
 * except CodeMirror's own `dark` flag (its fallback colors), which is updated on a change.
 * No network access and no web workers.
 *
 * Content-Security-Policy. ap-server sends `style-src 'self'` (no inline styles). CodeMirror puts
 * its styles in a `<style>` element when it lives in the page, which that policy blocks, but it
 * adopts them as a constructed stylesheet (`adoptedStyleSheets`, which the policy does not
 * restrict) when its root is a shadow root. So the editor is mounted inside a shadow root of its
 * host element. Custom properties inherit into a shadow tree, so the theme below still follows
 * the app's CSS variables. A browser without constructed stylesheets (before Chrome 73, Firefox
 * 101, Safari 16.4) gets the plain text area instead: `createEditor` throws and the caller keeps
 * its fallback.
 */
import { isDark, watchTheme } from './themeDom';
import {
  acceptCompletion,
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  type CompletionContext,
  type CompletionResult,
} from '@codemirror/autocomplete';
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands';
import { json } from '@codemirror/lang-json';
import {
  bracketMatching,
  foldGutter,
  foldKeymap,
  HighlightStyle,
  indentOnInput,
  syntaxHighlighting,
} from '@codemirror/language';
import { lintGutter, setDiagnostics, type Diagnostic } from '@codemirror/lint';
import { highlightSelectionMatches, search, searchKeymap } from '@codemirror/search';
import { Compartment, EditorState, Prec, type Extension } from '@codemirror/state';
import {
  drawSelection,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
} from '@codemirror/view';
import { tags } from '@lezer/highlight';
import type { BodyCompletion } from './consolebody';
import type { LintMode } from './jsonlint';

/** Asked for completions at a position; resolves to the options or null. Never throws into the editor. */
export type CompleteFn = (text: string, pos: number, explicit: boolean) => Promise<BodyCompletion | null> | BodyCompletion | null;

export interface EditorDiagnostic {
  from: number;
  to: number;
  message: string;
}

export interface EditorOptions {
  parent: HTMLElement;
  doc: string;
  readOnly: boolean;
  mode: LintMode;
  ariaLabel: string;
  /** Called after every edit made by the user (not for `setValue`). */
  onchange: (doc: string) => void;
  /** Ctrl+Enter or Cmd+Enter. */
  onsubmit?: (() => void) | undefined;
  /** Escape (when nothing inside the editor used it): the host moves focus out. */
  onescape?: (() => void) | undefined;
  /** Enables the completion popup; called lazily, at most once per typing pause. */
  complete?: CompleteFn | undefined;
}

export interface EditorHandle {
  getValue(): string;
  /** Replaces the whole document without calling `onchange`. */
  setValue(doc: string): void;
  setReadOnly(readOnly: boolean): void;
  setMode(mode: LintMode): void;
  setDiagnostics(items: readonly EditorDiagnostic[]): void;
  /** `aria-invalid` and `aria-describedby` of the editing surface. */
  setA11y(attrs: { invalid: boolean; describedBy: string | undefined }): void;
  setAriaLabel(label: string): void;
  getSelection(): { from: number; to: number };
  setSelection(from: number, to: number): void;
  focus(): void;
  destroy(): void;
}

const highlight = HighlightStyle.define([
  { tag: tags.propertyName, color: 'var(--syn-key)' },
  { tag: [tags.string, tags.special(tags.string)], color: 'var(--syn-string)' },
  { tag: [tags.number, tags.integer, tags.float], color: 'var(--syn-number)' },
  { tag: [tags.bool, tags.null, tags.atom, tags.keyword], color: 'var(--syn-literal)' },
  { tag: [tags.punctuation, tags.separator, tags.bracket, tags.squareBracket, tags.brace], color: 'var(--syn-punct)' },
  { tag: tags.invalid, color: 'var(--error)' },
]);

function theme(dark: boolean): Extension {
  return EditorView.theme(
    {
      '&': {
        color: 'var(--text)',
        backgroundColor: 'var(--surface)',
        fontSize: '12.5px',
        height: '100%',
      },
      '&.cm-focused': { outline: '2px solid var(--accent)', outlineOffset: '-1px' },
      '.cm-scroller': { fontFamily: 'var(--mono)', lineHeight: '1.55', overflow: 'auto' },
      '.cm-content': { fontFamily: 'var(--mono)', caretColor: 'var(--text)', padding: '6px 0' },
      '.cm-line': { padding: '0 8px' },
      '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text)' },
      '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection':
        { backgroundColor: 'color-mix(in srgb, var(--accent) 28%, transparent)' },
      '.cm-activeLine': { backgroundColor: 'color-mix(in srgb, var(--accent) 6%, transparent)' },
      '.cm-gutters': {
        backgroundColor: 'var(--surface-2)',
        color: 'var(--text-muted)',
        borderRight: '1px solid var(--border)',
      },
      '.cm-activeLineGutter': { backgroundColor: 'color-mix(in srgb, var(--accent) 10%, var(--surface-2))' },
      '.cm-foldPlaceholder': {
        backgroundColor: 'var(--surface-2)',
        border: '1px solid var(--border)',
        color: 'var(--text-muted)',
      },
      '&.cm-focused .cm-matchingBracket': {
        backgroundColor: 'color-mix(in srgb, var(--ok) 25%, transparent)',
        outline: '1px solid var(--ok)',
      },
      '&.cm-focused .cm-nonmatchingBracket': {
        backgroundColor: 'color-mix(in srgb, var(--error) 25%, transparent)',
      },
      '.cm-selectionMatch': { backgroundColor: 'color-mix(in srgb, var(--warn) 30%, transparent)' },
      '.cm-searchMatch': {
        backgroundColor: 'color-mix(in srgb, var(--warn) 35%, transparent)',
        outline: '1px solid var(--warn)',
      },
      '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'color-mix(in srgb, var(--accent) 40%, transparent)' },
      '.cm-panels': {
        backgroundColor: 'var(--surface-2)',
        color: 'var(--text)',
        borderColor: 'var(--border)',
        fontFamily: 'var(--font)',
      },
      '.cm-panel input, .cm-panel button, .cm-panel label': { fontSize: '12.5px' },
      '.cm-panel input[type=checkbox]': { marginRight: '3px' },
      '.cm-textfield': {
        backgroundColor: 'var(--surface)',
        color: 'var(--text)',
        border: '1px solid var(--border)',
        borderRadius: '4px',
      },
      '.cm-button': {
        backgroundImage: 'none',
        backgroundColor: 'var(--surface)',
        color: 'var(--text)',
        border: '1px solid var(--border)',
        borderRadius: '4px',
      },
      '.cm-tooltip': {
        backgroundColor: 'var(--surface)',
        color: 'var(--text)',
        border: '1px solid var(--border)',
        borderRadius: '6px',
        fontFamily: 'var(--font)',
      },
      '.cm-tooltip.cm-tooltip-autocomplete': { maxWidth: 'min(34rem, calc(100vw - 24px))' },
      '.cm-tooltip-autocomplete > ul': { fontFamily: 'var(--mono)', fontSize: '12.5px', maxHeight: '14rem' },
      '.cm-tooltip-autocomplete > ul > li': { display: 'flex', gap: '8px', alignItems: 'baseline', padding: '2px 8px' },
      '.cm-tooltip-autocomplete > ul > li[aria-selected]': {
        backgroundColor: 'var(--accent-soft)',
        color: 'var(--text)',
      },
      '.cm-completionLabel': { flex: '0 0 auto' },
      '.cm-completionMatchedText': { textDecoration: 'none', fontWeight: '700', color: 'var(--accent)' },
      '.cm-completionDetail': { marginLeft: 'auto', color: 'var(--text-muted)', fontStyle: 'normal', flex: '0 0 auto', fontSize: '11.5px' },
      '.ap-complete-info': {
        color: 'var(--text-muted)',
        fontFamily: 'var(--font)',
        fontSize: '12px',
        overflow: 'hidden',
        textOverflow: 'ellipsis',
        whiteSpace: 'nowrap',
        minWidth: '0',
        flex: '1 1 auto',
      },
      '.cm-diagnostic': { padding: '4px 8px', borderLeftWidth: '4px' },
      '.cm-diagnostic-error': { borderLeftColor: 'var(--error)' },
      '.cm-gutter-lint .cm-gutterElement': { padding: '0 2px' },
    },
    { dark },
  );
}

function languageFor(mode: LintMode): Extension {
  // NDJSON is highlighted with the JSON grammar line by line; a document with several top-level
  // values only costs the grammar some error nodes after the first one, which still carry tokens.
  return mode === 'text' ? [] : json();
}


/** The completion extension: the popup, its keyboard, and the source that calls `complete`. */
function completionExtension(complete: CompleteFn): Extension {
  const source = async (context: CompletionContext): Promise<CompletionResult | null> => {
    let result: BodyCompletion | null;
    try {
      result = await complete(context.state.doc.toString(), context.pos, context.explicit);
    } catch (e) {
      console.error('completion failed', e);
      return null;
    }
    if (!result || context.aborted) return null;
    // The popup filters by the text between `from` and `to` (the cursor); an accepted option also
    // replaces the rest of the token after the cursor (a closing quote, the rest of a word).
    const tail = Math.max(0, result.end - result.to);
    return {
      from: result.from,
      to: result.to,
      validFor: result.validFor,
      filter: true,
      options: result.options.map((o, i) => ({
        label: o.label,
        detail: o.detail,
        type: o.kind === 'key' ? 'property' : o.kind === 'field' ? 'variable' : 'enum',
        boost: Math.max(-99, -i),
        info: undefined,
        apply: (view, _c, from, to) => {
          view.dispatch({
            changes: { from, to: Math.min(view.state.doc.length, to + tail), insert: o.insert },
            selection: { anchor: from + (o.caret ?? o.insert.length) },
            userEvent: 'input.complete',
          });
        },
        // The one-line documentation rides in the list row (no side panel: it would not fit at 320 px).
        ...({ apInfo: o.info } as object),
      })),
    };
  };
  return [
    autocompletion({
      override: [source],
      activateOnTyping: true,
      icons: false,
      maxRenderedOptions: 80,
      addToOptions: [
        {
          position: 60,
          render: (completion) => {
            const text = (completion as { apInfo?: string }).apInfo;
            if (!text) return null;
            const span = document.createElement('span');
            span.className = 'ap-complete-info';
            span.textContent = text;
            return span;
          },
        },
      ],
    }),
    // Tab accepts the highlighted option while the popup is open; otherwise it leaves the editor.
    Prec.highest(keymap.of([{ key: 'Tab', run: acceptCompletion }])),
  ];
}

/** True when the browser can adopt a constructed stylesheet into a shadow root. */
function supportsAdoptedStyles(): boolean {
  return (
    typeof CSSStyleSheet !== 'undefined' &&
    'replaceSync' in CSSStyleSheet.prototype &&
    typeof ShadowRoot !== 'undefined' &&
    'adoptedStyleSheets' in ShadowRoot.prototype
  );
}

export function createEditor(opts: EditorOptions): EditorHandle {
  if (!supportsAdoptedStyles()) throw new Error('constructed stylesheets are not supported');
  const language = new Compartment();
  const editable = new Compartment();
  const themeSlot = new Compartment();
  const attrs = new Compartment();
  const label = new Compartment();
  const closer = new Compartment();
  let quiet = false; // true while `setValue` writes: the update listener must not echo it

  const contentAttrs = (a: { invalid: boolean; describedBy: string | undefined }) =>
    EditorView.contentAttributes.of({
      ...(a.invalid ? { 'aria-invalid': 'true' } : {}),
      ...(a.describedBy ? { 'aria-describedby': a.describedBy } : {}),
    });
  // A read-only view is a scrollable region: it must be reachable by keyboard (axe
  // scrollable-region-focusable), so its content takes a tab stop; the focus ring is `.cm-focused`.
  const editableExt = (readOnly: boolean): Extension => [
    EditorView.editable.of(!readOnly),
    EditorState.readOnly.of(readOnly),
    EditorView.contentAttributes.of(readOnly ? { tabindex: '0', 'aria-readonly': 'true' } : {}),
  ];
  const labelAttrs = (text: string) => EditorView.contentAttributes.of({ 'aria-label': text, role: 'textbox', 'aria-multiline': 'true' });

  const state = EditorState.create({
    doc: opts.doc,
    extensions: [
      lineNumbers(),
      highlightActiveLineGutter(),
      foldGutter(),
      lintGutter(),
      history(),
      drawSelection(),
      indentOnInput(),
      bracketMatching(),
      closer.of(opts.readOnly ? [] : closeBrackets()),
      opts.complete && !opts.readOnly ? completionExtension(opts.complete) : [],
      highlightActiveLine(),
      highlightSelectionMatches(),
      syntaxHighlighting(highlight),
      search({ top: true }),
      EditorView.lineWrapping,
      themeSlot.of(theme(isDark())),
      language.of(languageFor(opts.mode)),
      editable.of(editableExt(opts.readOnly)),
      attrs.of(contentAttrs({ invalid: false, describedBy: undefined })),
      label.of(labelAttrs(opts.ariaLabel)),
      // No Tab binding on purpose: Tab and Shift+Tab leave the editor (no keyboard trap).
      // Escape also moves focus out, after the search panel or a selection used it first.
      keymap.of([
        {
          key: 'Mod-Enter',
          run: () => {
            opts.onsubmit?.();
            return opts.onsubmit !== undefined;
          },
        },
        ...closeBracketsKeymap,
        ...defaultKeymap,
        ...historyKeymap,
        ...foldKeymap,
        ...searchKeymap,
        {
          key: 'Escape',
          run: () => {
            opts.onescape?.();
            return opts.onescape !== undefined;
          },
        },
      ]),
      EditorView.updateListener.of((update) => {
        if (update.docChanged && !quiet) opts.onchange(update.state.doc.toString());
      }),
    ],
  });
  const shadow = opts.parent.shadowRoot ?? opts.parent.attachShadow({ mode: 'open' });
  const mount = document.createElement('div');
  mount.style.height = '100%';
  shadow.replaceChildren(mount);
  const view = new EditorView({ state, parent: mount, root: shadow });

  const stopTheme = watchTheme(() => view.dispatch({ effects: themeSlot.reconfigure(theme(isDark())) }));

  return {
    getValue: () => view.state.doc.toString(),
    setValue(doc) {
      if (doc === view.state.doc.toString()) return;
      quiet = true;
      try {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: doc }, selection: { anchor: 0 } });
      } finally {
        quiet = false;
      }
    },
    setReadOnly(readOnly) {
      view.dispatch({
        effects: [
          editable.reconfigure(editableExt(readOnly)),
          closer.reconfigure(readOnly ? [] : closeBrackets()),
        ],
      });
    },
    setMode(mode) {
      view.dispatch({ effects: language.reconfigure(languageFor(mode)) });
    },
    setDiagnostics(items) {
      const length = view.state.doc.length;
      const diagnostics: Diagnostic[] = items.map((d) => {
        // A zero-width mark (the error is at the end of the text) is moved onto the last character.
        let from = Math.min(Math.max(d.from, 0), length);
        let to = Math.min(Math.max(d.to, from), length);
        if (to === from && from > 0) from -= 1;
        else if (to === from) to = Math.min(1, length);
        return { from, to, severity: 'error', message: d.message };
      });
      view.dispatch(setDiagnostics(view.state, diagnostics));
    },
    setA11y(a) {
      view.dispatch({ effects: attrs.reconfigure(contentAttrs(a)) });
    },
    setAriaLabel(text) {
      view.dispatch({ effects: label.reconfigure(labelAttrs(text)) });
    },
    getSelection() {
      const { from, to } = view.state.selection.main;
      return { from, to };
    },
    setSelection(from, to) {
      const length = view.state.doc.length;
      view.dispatch({ selection: { anchor: Math.min(from, length), head: Math.min(to, length) } });
    },
    focus: () => view.focus(),
    destroy() {
      stopTheme();
      view.destroy();
    },
  };
}
