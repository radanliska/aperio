<script lang="ts">
  import type { Snippet } from 'svelte';
  import { onMount } from 'svelte';
  import { isConfirmed } from '../lib/ops';

  interface Props {
    title: string;
    /** `danger` (red confirm button, focus starts on Cancel), `warn`, or `normal`. */
    tone?: 'danger' | 'warn' | 'normal';
    confirmLabel: string;
    /** The user must type this before the button enables (null: nothing to type). */
    phrase?: string | null;
    /** How the typed text is checked against `phrase` (default: `isConfirmed`, case-insensitive). A document id is case sensitive. */
    phraseMatches?: (typed: string) => boolean;
    /** Replaces the sentence above the phrase field (default: "Type <phrase> to confirm:"). */
    phraseLabel?: string;
    /** Whether Enter in the phrase field confirms (default true; a deletion turns it off). */
    enterConfirms?: boolean;
    /** Extra reason to keep the button disabled (invalid form fields). */
    confirmDisabled?: boolean;
    /** An error to show inside the dialog (a refused request, for example). */
    error?: string | null;
    busy?: boolean;
    /** Where focus starts: `auto` (the safe button, or the phrase field) or `none` (the browser picks the first field of a form). */
    focus?: 'auto' | 'none';
    /** Label of the cancel button (default `Cancel`). */
    cancelLabel?: string;
    /** Only the cancel button (a dialog that just shows something). */
    hideConfirm?: boolean;
    /** A wider dialog (editors, tables). */
    wide?: boolean;
    /** Why the confirm button is off for a known refusal: an `AccessReason`, shown next to the button. */
    reason?: Snippet;
    /** `aria-describedby` of the confirm button (the id of that reason). */
    confirmDescribedby?: string | undefined;
    /** `title` of the confirm button. */
    confirmTitle?: string | undefined;
    onconfirm: (typed: string) => void;
    oncancel: () => void;
    children: Snippet;
  }

  let {
    title,
    tone = 'normal',
    confirmLabel,
    phrase = null,
    phraseMatches,
    phraseLabel,
    enterConfirms = true,
    confirmDisabled = false,
    error = null,
    busy = false,
    focus = 'auto',
    cancelLabel = 'Cancel',
    hideConfirm = false,
    wide = false,
    reason,
    confirmDescribedby,
    confirmTitle,
    onconfirm,
    oncancel,
    children,
  }: Props = $props();

  let dialog = $state<HTMLDialogElement>();
  let typed = $state('');
  let input = $state<HTMLInputElement>();
  let cancelBtn = $state<HTMLButtonElement>();
  let confirmBtn = $state<HTMLButtonElement>();
  let opener: Element | null = null;

  const enabled = $derived(!busy && !confirmDisabled && (phraseMatches ? phraseMatches(typed) : isConfirmed(phrase, typed)));
  const phraseIsCount = $derived(phrase !== null && /^\d+$/.test(phrase));

  onMount(() => {
    opener = document.activeElement;
    dialog?.showModal();
    // Dangerous actions start on the safe choice; a typed phrase starts in its field.
    if (focus === 'none') {
      // showModal() already focused the first control inside.
    } else if (input) input.focus();
    else if (tone !== 'normal') cancelBtn?.focus();
    else confirmBtn?.focus();
    return () => {
      if (dialog?.open) dialog.close();
      if (opener instanceof HTMLElement && document.contains(opener)) opener.focus();
    };
  });

  function onCancelEvent(e: Event) {
    e.preventDefault(); // Escape: we close it ourselves so the parent stays in control
    if (!busy) oncancel();
  }

  /** Keeps Tab inside the dialog. */
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && e.target === input) {
      e.preventDefault();
      if (enabled && enterConfirms) onconfirm(typed);
      return;
    }
    if (e.key !== 'Tab' || !dialog) return;
    const items = [...dialog.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], [tabindex]')].filter(
      (el) => !el.hasAttribute('disabled') && el.tabIndex >= 0 && el.offsetParent !== null,
    );
    if (items.length === 0) return;
    const first = items[0]!;
    const last = items[items.length - 1]!;
    const active = document.activeElement;
    if (e.shiftKey && (active === first || !dialog.contains(active))) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && (active === last || !dialog.contains(active))) {
      e.preventDefault();
      first.focus();
    }
  }
</script>

<dialog
  bind:this={dialog}
  class="confirm {tone}"
  class:wide
  aria-labelledby="confirm-title"
  oncancel={onCancelEvent}
  onkeydown={onKeydown}
  data-testid="confirm-dialog"
>
  <form method="dialog" onsubmit={(e) => e.preventDefault()}>
    <h2 id="confirm-title">{title}</h2>
    <div class="body">
      {@render children()}
    </div>

    {#if phrase !== null}
      <label class="phrase">
        {#if phraseLabel}
          <span>{phraseLabel}</span>
        {:else if phraseIsCount}
          <span>Type the number of indices (<strong>{phrase}</strong>) to confirm:</span>
        {:else}
          <span>Type <strong>{phrase}</strong> to confirm:</span>
        {/if}
        <input
          bind:this={input}
          bind:value={typed}
          type="text"
          autocomplete="off"
          spellcheck="false"
          aria-label="Confirmation phrase"
          data-testid="confirm-phrase"
        />
      </label>
    {/if}

    {#if error}
      <p class="error" role="alert">{error}</p>
    {/if}

    <div class="actions">
      <button type="button" bind:this={cancelBtn} onclick={() => !busy && oncancel()} data-testid="confirm-cancel">{cancelLabel}</button>
      {#if reason}{@render reason()}{/if}
      {#if !hideConfirm}
        <button
          type="button"
          bind:this={confirmBtn}
          class="go {tone}"
          disabled={!enabled}
          aria-describedby={confirmDescribedby}
          title={confirmTitle}
          onclick={() => enabled && onconfirm(typed)}
          data-testid="confirm-ok"
        >
          {confirmLabel}
        </button>
      {/if}
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(560px, calc(100vw - 32px));
    max-height: calc(100vh - 48px);
    padding: 0;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.35);
    overflow: auto;
  }
  dialog.wide {
    width: min(860px, calc(100vw - 32px));
  }
  dialog::backdrop {
    background: rgba(10, 12, 16, 0.55);
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 18px 20px;
  }
  h2 {
    font-size: 17px;
  }
  .danger h2 {
    color: var(--error);
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .phrase {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .phrase input {
    font-family: var(--mono);
  }
  .error {
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--error);
    border-radius: 4px;
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 10px;
    margin-top: 4px;
  }
  .actions button {
    padding: 6px 16px;
  }
  .go {
    font-weight: 600;
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
  }
  .go.danger {
    background: var(--error);
    border-color: var(--error);
  }
  .go.warn {
    background: var(--warn);
    border-color: var(--warn);
    color: #1c1e21;
  }
</style>
