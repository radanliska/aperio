<script lang="ts" module>
  import type { EditorHandle } from '../lib/codeeditor';

  // One load of the CodeMirror chunk for every editor on the page; a failed load can be retried
  // by the next editor that mounts.
  let loader: Promise<typeof import('../lib/codeeditor')> | null = null;
  function loadEditorModule(): Promise<typeof import('../lib/codeeditor')> {
    loader ??= import('../lib/codeeditor').catch((error: unknown) => {
      loader = null;
      throw error;
    });
    return loader;
  }

</script>

<script lang="ts">
  // A reusable editor for JSON, newline-delimited JSON, and plain text, built on CodeMirror 6.
  //
  //   <JsonEditor bind:value={body} bind:valid ariaLabel="Request body" height="14rem" onsubmit={send} />
  //
  // - `complete` (optional) enables the completion popup: Arrow keys move, Enter or Tab accept,
  //   Escape closes it (and only then leaves the editor), Ctrl+Space opens it.
  // - Live validation while typing (debounced 150 ms): the first error is marked in the text and
  //   named below with its line and column. `valid` and `error` are bindable, `onvalid` is called
  //   after every validation. `mode="ndjson"` checks every non-blank line as JSON.
  // - CodeMirror is loaded lazily as its own chunk; a plain <textarea> with the same validation
  //   is shown while it loads and stays if it cannot be loaded.
  // - Keyboard: Tab and Shift+Tab leave the editor (it never traps focus), Escape leaves it too,
  //   Ctrl/Cmd+Enter calls `onsubmit`. Light and dark follow the app's CSS variables.
  import { onMount, untrack } from 'svelte';
  import type { CompleteFn } from '../lib/codeeditor';
  import { lintText, type LintMode, type LintResult } from '../lib/jsonlint';
  import Hint from './Hint.svelte';

  const TEXT = {
    validJson: 'Valid JSON',
    validNdjson: 'Valid NDJSON: one JSON value on every line',
    empty: 'Empty',
    required: 'A value is required',
    error: (p: { line: number; column: number; message: string }) => `Line ${p.line}, column ${p.column}: ${p.message}`,
    goToError: 'Go to the error',
    keyboardHint:
      'Tab and Shift+Tab move focus out of the editor, and so does Escape. Ctrl+Enter (Cmd+Enter on a Mac) sends the request when the page offers it. Ctrl+] and Ctrl+[ indent, Ctrl+F searches, Ctrl+Z undoes. Long values can be folded with the arrows in the margin.',
    keyboardHintLabel: 'Keyboard help for the editor',
  };

  /** Pause after the last keystroke before the text is validated. */
  const LINT_DELAY_MS = 150;

  interface Props {
    /** The text. Bindable. */
    value?: string;
    readOnly?: boolean;
    mode?: LintMode;
    /** True while the text is valid (an empty text counts as valid unless `required`). Bindable. */
    valid?: boolean;
    /** The first error, or null. Bindable. */
    error?: LintResult | null;
    /** Called after every validation. */
    onvalid?: (ok: boolean, error: LintResult | null) => void;
    /** An empty text is an error. */
    required?: boolean;
    /** Accessible name of the editor. */
    ariaLabel: string;
    /** CSS height of the editing area, for example `14rem`. */
    height?: string;
    /** Ctrl+Enter or Cmd+Enter. */
    onsubmit?: () => void;
    /** Shown in the plain text area while it is empty. */
    placeholder?: string;
    /** Prefix of the `data-testid` attributes (default `json-editor`). */
    testid?: string;
    /** Turns on the completion popup (keys, values, field names); see `lib/consolecomplete.ts`. */
    complete?: CompleteFn;
  }

  let {
    value = $bindable(''),
    readOnly = false,
    mode = 'json',
    valid = $bindable(true),
    error = $bindable(null),
    onvalid,
    required = false,
    ariaLabel,
    height = '14rem',
    onsubmit,
    placeholder = '',
    testid = 'json-editor',
    complete,
  }: Props = $props();

  const statusId = `je-status-${Math.random().toString(36).slice(2, 9)}`;
  let root = $state<HTMLDivElement>();
  let host = $state<HTMLDivElement>();
  let area = $state<HTMLTextAreaElement>();
  let cm = $state.raw<EditorHandle | null>(null);
  let destroyed = false;

  const shownResult = $derived(readOnly || mode === 'text' ? null : error);
  const status = $derived.by(() => {
    if (readOnly || mode === 'text') return null;
    if (error) {
      return {
        state: error.empty ? 'empty' : 'invalid',
        text: error.empty ? TEXT.required : TEXT.error({ line: error.line, column: error.column, message: error.message }),
      };
    }
    if (value.trim() === '') return { state: 'empty', text: TEXT.empty };
    return { state: 'valid', text: mode === 'ndjson' ? TEXT.validNdjson : TEXT.validJson };
  });

  // ---- loading CodeMirror ----
  onMount(() => {
    loadEditorModule()
      .then((mod) => {
        if (destroyed || !host) return;
        const focused = area !== undefined && document.activeElement === area;
        const selection = area ? { from: area.selectionStart, to: area.selectionEnd } : { from: 0, to: 0 };
        const handle = mod.createEditor({
          parent: host,
          doc: untrack(() => value),
          readOnly: untrack(() => readOnly),
          mode: untrack(() => mode),
          ariaLabel: untrack(() => ariaLabel),
          onchange: (doc) => {
            value = doc;
          },
          onsubmit: untrack(() => onsubmit) ? () => onsubmit?.() : undefined,
          onescape: () => root?.focus(),
          complete: untrack(() => complete) ? (t, p, x) => complete?.(t, p, x) ?? null : undefined,
        });
        if (focused) {
          // The user was already typing in the plain text area: carry on where they were.
          handle.setSelection(selection.from, selection.to);
          handle.focus();
        }
        cm = handle;
      })
      .catch(() => {
        // The chunk could not be fetched: the text area stays, with the same validation.
      });
    return () => {
      destroyed = true;
      clearTimeout(timer);
      cm?.destroy();
      cm = null;
    };
  });

  // ---- keeping the editor and the props in step ----
  $effect(() => {
    const next = value;
    untrack(() => cm?.setValue(next));
  });
  $effect(() => {
    const ro = readOnly;
    untrack(() => cm?.setReadOnly(ro));
  });
  $effect(() => {
    const m = mode;
    untrack(() => cm?.setMode(m));
  });
  $effect(() => {
    const label = ariaLabel;
    untrack(() => cm?.setAriaLabel(label));
  });
  $effect(() => {
    const invalid = shownResult !== null && !shownResult.ok;
    cm?.setA11y({ invalid, describedBy: status ? statusId : undefined });
  });
  $effect(() => {
    const r = shownResult;
    cm?.setDiagnostics(r && !r.ok && !r.empty ? [{ from: r.offset, to: r.offset + 1, message: r.message }] : []);
  });

  // ---- validation, debounced ----
  let timer: ReturnType<typeof setTimeout> | undefined;
  let first = true;

  function validate(text: string, m: LintMode, req: boolean) {
    let result = lintText(text, m);
    if (result.ok && result.empty && req) {
      result = { ok: false, empty: true, line: 1, column: 1, offset: 0, message: TEXT.required };
    }
    error = result.ok ? null : result;
    valid = result.ok;
    onvalid?.(result.ok, result.ok ? null : result);
  }

  $effect(() => {
    const text = value;
    const m = mode;
    const req = required;
    const ro = readOnly;
    clearTimeout(timer);
    if (ro) {
      untrack(() => {
        error = null;
        valid = true;
      });
      return;
    }
    if (first) {
      // The first state is known at once; only later edits wait for the typing to pause.
      first = false;
      untrack(() => validate(text, m, req));
      return;
    }
    timer = setTimeout(() => validate(text, m, req), LINT_DELAY_MS);
    return () => clearTimeout(timer);
  });

  function goToError() {
    const r = error;
    if (!r || r.offset < 0) return;
    if (cm) {
      cm.setSelection(r.offset, r.offset);
      cm.focus();
    } else if (area) {
      area.focus();
      area.setSelectionRange(r.offset, r.offset);
    }
  }

  function onAreaKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && onsubmit) {
      e.preventDefault();
      onsubmit();
    } else if (e.key === 'Escape') {
      root?.focus();
    }
  }
</script>

<div class="je" bind:this={root} tabindex="-1" data-testid={testid} data-engine={cm ? 'codemirror' : 'textarea'} data-mode={mode}>
  <div class="frame" style:height>
    {#if !cm}
      <textarea
        bind:this={area}
        bind:value
        class="plain"
        readonly={readOnly}
        spellcheck="false"
        autocomplete="off"
        autocapitalize="off"
        aria-label={ariaLabel}
        aria-invalid={shownResult !== null && !shownResult.ok}
        aria-describedby={status ? statusId : undefined}
        {placeholder}
        data-testid="{testid}-textarea"
        onkeydown={onAreaKeydown}
      ></textarea>
    {/if}
    <div class="host" bind:this={host} hidden={!cm} data-testid="{testid}-cm"></div>
  </div>
  {#if status}
    <div class="statusbar">
      <div
        id={statusId}
        class="status {status.state}"
        role="status"
        aria-live="polite"
        data-testid="{testid}-status"
        data-state={status.state}
      >
        {status.text}
      </div>
      {#if status.state === 'invalid'}
        <button type="button" class="link" onclick={goToError} data-testid="{testid}-goto">{TEXT.goToError}</button>
      {/if}
      <Hint text={TEXT.keyboardHint} label={TEXT.keyboardHintLabel} align="end" />
    </div>
  {/if}
</div>

<style>
  .je {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    outline: none;
  }
  .frame {
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface);
    overflow: hidden;
    min-height: 3rem;
  }
  .frame:focus-within {
    border-color: var(--accent);
  }
  .host {
    height: 100%;
  }
  .host[hidden] {
    display: none;
  }
  .plain {
    display: block;
    width: 100%;
    height: 100%;
    margin: 0;
    padding: 6px 8px;
    border: none;
    resize: none;
    background: var(--surface);
    color: var(--text);
    font: 12.5px/1.55 var(--mono);
    outline: none;
  }
  .statusbar {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 1.5em;
    font-size: 12.5px;
  }
  .status {
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .status.valid::before {
    content: '\2713\00a0';
    color: var(--ok-text);
    font-weight: 700;
  }
  .status.invalid {
    color: var(--error);
    font-weight: 600;
  }
  .status.invalid::before {
    content: '\2715\00a0';
  }
</style>
