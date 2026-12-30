<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import type { ConsoleResponse } from '../api-types/ConsoleResponse';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import {
    allowsBody,
    bodyMode,
    bodyPreview,
    buildCurl,
    confirmReason,
    EXAMPLES,
    METHODS,
    PRETTY_LIMIT_BYTES,
    splitRequestLine,
    statusClass,
    warningMessages,
    type ConfirmReason,
    type ConsoleMethod,
  } from '../lib/console';
  import {
    addSaved,
    loadDraft,
    loadHistory,
    loadSaved,
    pushHistory,
    removeHistory,
    removeSaved,
    saveDraft,
    saveHistory,
    saveSaved,
    type HistoryEntry,
    type RequestDraft,
    type SavedEntry,
  } from '../lib/consolestore';
  import { formatBytes } from '../lib/format';
  import { lintJson, lintText, prettyJson, type LintResult } from '../lib/jsonlint';
  import { storage } from '../lib/storage';
  import { createBodyComplete } from '../lib/consolecomplete';
  import { createFieldProvider, type FieldsResult } from '../lib/consolefields';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import ConsoleHistory from './ConsoleHistory.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import ConsolePathBox from './ConsolePathBox.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    introShort: 'Send one request to the cluster as the account you are signed in with.',
    intro:
      'Send one request to the cluster as the account you are signed in with. Elasticsearch decides what is allowed. DELETE requests and any _delete_by_query ask for confirmation first. Requests are sent one at a time. The method, the path, and the body keys are completed from the Elasticsearch REST API specification (8.19 and 9.0; a key that exists in one major only is marked), names of indices, aliases, data streams, templates, policies, repositories, and snapshots come from the lists the app already holds, and field names come from the mapping of the index in the path. Arrow keys move through the suggestions, Enter or Tab accept, Escape closes the list, Ctrl+Space opens it in the body.',
    introLabel: 'About the REST console',
    requestRegion: 'Request',
    responseRegion: 'Response',
    method: 'Method',
    path: 'Path and query',
    pathPlaceholder: '/_cluster/health',
    pathHint:
      'Starts with a single slash, for example /_cat/indices?v. Suggestions for endpoints and names appear while you type; Enter sends the request unless a suggestion is highlighted. Pasting a full request line such as GET /_cat/indices?v also sets the method. Characters outside ASCII, #, @ in the path, backslashes and .. segments are refused.',
    send: 'Send',
    sending: 'Sending…',
    cancel: 'Cancel',
    shortcutHint:
      'Ctrl+Enter (Cmd+Enter on a Mac) sends the request from anywhere on this page, also from inside the body editor. Requests with the DELETE method and _delete_by_query ask for confirmation first.',
    shortcutHintLabel: 'About the Send shortcut',
    shortcutTitle: 'Ctrl+Enter or Cmd+Enter',
    examples: 'Examples',
    examplesPlaceholder: 'Load an example…',
    examplesHint: 'Fills the method, the path, and the body. Nothing is sent until you press Send.',
    copyCurl: 'Copy as curl',
    copyCurlHint:
      'Copies a curl command for the request in the editor. The address is a placeholder (ES_HOST) and the user is USER: curl asks for the password. Nothing of your session is in it.',
    copied: 'Copied to the clipboard.',
    copyFailed: 'The browser did not allow copying. Select the text and press Ctrl+C.',
    body: 'Request body',
    fieldsNote: (p: { note: string }) => p.note,
    bodyEmptyForHead: 'A HEAD request has no body.',
    bodyKind: (p: { ndjson: boolean }) => (p.ndjson ? 'NDJSON: one JSON value per line (bulk and multi-search bodies)' : 'JSON'),
    blocked: (p: { ndjson: boolean; line: number; column: number }) =>
      `The body is not valid ${p.ndjson ? 'NDJSON' : 'JSON'} (line ${p.line}, column ${p.column}). Fix it to send the request.`,
    bodyNotStored: 'The body of this request was too large to be kept in the history.',
    waiting: 'Waiting for the answer…',
    status: (p: { status: number; text: string }) => (p.text ? `${p.status} ${p.text}` : `${p.status}`),
    took: (p: { ms: number }) => (p.ms >= 1000 ? `${(p.ms / 1000).toFixed(1)} s` : `${p.ms} ms`),
    size: (p: { size: string }) => p.size,
    truncated: (p: { size: string }) =>
      `The answer is longer than the server returns: only the first ${p.size} are shown.`,
    warningTitle: 'Elasticsearch warning',
    warningHint: 'Elasticsearch sends a Warning header for deprecated features and similar problems; the request itself worked.',
    headers: (p: { count: number }) => `Headers (${p.count})`,
    emptyBody: 'The answer has no body.',
    copyResponse: 'Copy response',
    responseLabel: 'Response body',
    sentLine: (p: { method: string; path: string }) => `${p.method} ${p.path}`,
    confirmTitle: 'Send this request?',
    confirmDelete: 'A DELETE request removes data or configuration in Elasticsearch, and it cannot be undone.',
    confirmDeleteByQuery: 'A _delete_by_query request deletes every document that matches its query, and it cannot be undone.',
    confirmSend: (p: { method: string }) => `Send ${p.method} request`,
    confirmMethod: 'Method',
    confirmPath: 'Path',
    confirmBody: 'Body',
    confirmNoBody: '(no body)',
    confirmCut: 'The body is cut here; the request sends all of it.',
  };

  let { ctx }: { ctx: ClusterContext } = $props();

  // ---- the request being edited ----
  const draft = untrack(() => loadDraft(storage));
  let method = $state<ConsoleMethod>(draft?.method ?? 'GET');
  let path = $state(draft?.path ?? '/_cluster/health');
  let body = $state(draft?.body ?? '');
  let bodyValid = $state(true);
  let bodyError = $state<LintResult | null>(null);

  // ---- completion ----
  let fieldsNote = $state('');
  const fieldProvider = untrack(() =>
    createFieldProvider(ctx.apiBase, (r: FieldsResult) => {
      fieldsNote = r.note;
    }),
  );
  const complete = createBodyComplete({
    request: () => ({ method, path }),
    ndjson: () => bodyMode(path) === 'ndjson',
    fields: fieldProvider,
  });

  const mode = $derived(bodyMode(path));
  const hasBody = $derived(allowsBody(method));
  /** The live state; the check at send time uses the text itself. */
  const blockedBy = $derived(hasBody && !bodyValid && bodyError && !bodyError.empty ? bodyError : null);

  // ---- history and saved requests ----
  let history = $state<HistoryEntry[]>(untrack(() => loadHistory(storage)));
  let saved = $state<SavedEntry[]>(untrack(() => loadSaved(storage)));
  function storageWorks(): boolean {
    try {
      localStorage.setItem('ap.console.probe', '1');
      localStorage.removeItem('ap.console.probe');
      return true;
    } catch {
      return false;
    }
  }
  const storageOk = storageWorks();
  let notice = $state<string | null>(null);

  // The open request is kept for the next visit: written after the typing pauses, and at once
  // when the page is left or the tab is closed.
  let draftTimer: ReturnType<typeof setTimeout> | undefined;
  function flushDraft() {
    clearTimeout(draftTimer);
    saveDraft(storage, { method, path, body });
  }
  $effect(() => {
    void [method, path, body];
    clearTimeout(draftTimer);
    draftTimer = setTimeout(flushDraft, 400);
  });
  onMount(() => {
    window.addEventListener('pagehide', flushDraft);
    return () => {
      window.removeEventListener('pagehide', flushDraft);
      flushDraft();
    };
  });

  // ---- sending ----
  let sending = $state(false);
  let controller: AbortController | undefined;
  let response = $state.raw<ConsoleResponse | null>(null);
  let sent = $state<RequestDraft | null>(null);
  let failure = $state<unknown>(null);
  let sentAt = $state(0);

  interface Pending {
    method: ConsoleMethod;
    path: string;
    body: string;
    reason: ConfirmReason;
  }
  let pending = $state<Pending | null>(null);

  /** Entry point of the button, Enter in the path box, and Ctrl/Cmd+Enter. */
  function requestSend() {
    if (sending || pending) return;
    const text = path.trim();
    if (text === '') return;
    notice = null;
    const check = hasBody ? lintText(body, mode) : null;
    if (check && !check.ok) {
      // The editor's own check is debounced: this one cannot be out of date.
      bodyError = check;
      bodyValid = false;
      return;
    }
    const reason = confirmReason(method, text);
    if (reason) {
      pending = { method, path: text, body: hasBody ? body : '', reason };
      return;
    }
    void doSend({ method, path: text, body: hasBody ? body : '' }, false);
  }

  async function doSend(req: RequestDraft, confirmed: boolean) {
    pending = null;
    sending = true;
    failure = null;
    controller = new AbortController();
    try {
      const res = await api.post<ConsoleResponse>(
        `${ctx.apiBase}/console`,
        {
          method: req.method,
          path: req.path,
          ...(req.body.trim() !== '' ? { body: req.body } : {}),
          ...(confirmed ? { confirmed: true } : {}),
        },
        controller.signal,
      );
      response = res;
      sent = req;
      sentAt = Date.now();
      history = pushHistory(history, req, Date.now(), res.status);
      saveHistory(storage, history);
    } catch (e) {
      if (e instanceof DOMException && e.name === 'AbortError') return;
      failure = e;
      response = null;
    } finally {
      sending = false;
      controller = undefined;
    }
  }

  function cancelSend() {
    controller?.abort();
  }

  onMount(() => () => controller?.abort());

  function onKey(e: KeyboardEvent) {
    // The editors handle the shortcut themselves and mark the event as handled.
    if (e.defaultPrevented || pending) return;
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      requestSend();
    }
  }

  function onPathKey(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      applyPathText();
      requestSend();
    }
  }

  /** A pasted request line (`GET /x`) sets the method as well. */
  function applyPathText() {
    const parts = splitRequestLine(path);
    if (parts.method) method = parts.method;
    path = parts.path;
  }

  // ---- loading requests ----
  function load(req: RequestDraft & { bodyOmitted?: boolean }) {
    method = req.method;
    path = req.path;
    body = req.body;
    notice = req.bodyOmitted ? TEXT.bodyNotStored : null;
  }

  function pickExample(e: Event) {
    const select = e.currentTarget as HTMLSelectElement;
    const example = EXAMPLES[Number(select.value)];
    select.value = '';
    if (!example) return;
    load(example);
  }

  // ---- history and saved lists ----
  function removeFromHistory(id: string) {
    history = removeHistory(history, id);
    saveHistory(storage, history);
  }
  function clearHistory() {
    history = [];
    saveHistory(storage, history);
  }
  function saveCurrent(name: string) {
    const next = addSaved(saved, name, { method, path: path.trim(), body }, Date.now());
    if (!next) return;
    saved = next;
    saveSaved(storage, saved);
  }
  function deleteSaved(id: string) {
    saved = removeSaved(saved, id);
    saveSaved(storage, saved);
  }

  // ---- the response ----
  const contentType = $derived(response?.headers['content-type'] ?? '');
  const shown = $derived.by(() => {
    const r = response;
    if (!r || r.body === '') return null;
    const maybeJson = /json/i.test(contentType) || /^\s*[{[]/.test(r.body);
    if (maybeJson && !r.truncated && r.body_bytes <= PRETTY_LIMIT_BYTES && lintJson(r.body).ok) {
      return { text: prettyJson(r.body), mode: 'json' as const };
    }
    return { text: r.body, mode: 'text' as const };
  });
  const warnings = $derived(warningMessages(response?.headers['warning']));
  const headerList = $derived(Object.entries(response?.headers ?? {}).filter(([k]) => k !== 'warning'));

  let copyNote = $state<string | null>(null);
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  onMount(() => () => clearTimeout(copyTimer));
  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      copyNote = TEXT.copied;
    } catch {
      copyNote = TEXT.copyFailed;
    }
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => (copyNote = null), 4000);
  }
  function copyCurl() {
    void copy(buildCurl({ method, path: path.trim(), body: hasBody ? body : '', insecure: ctx.summary?.insecure ?? false }));
  }

  const preview = $derived(pending ? bodyPreview(pending.body) : null);
  const suggestedName = $derived(`${method} ${path.trim()}`.slice(0, 80));
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="console" onkeydown={onKey} data-testid="console">
  <div class="main">
    <section class="request" aria-label={TEXT.requestRegion}>
      <p class="intro">
        {TEXT.introShort}<Hint text={TEXT.intro} label={TEXT.introLabel} />
      </p>
      <div class="line">
        <label class="method">
          <span class="sr">{TEXT.method}</span>
          <select bind:value={method} aria-label={TEXT.method} data-testid="console-method">
            {#each METHODS as m (m)}<option value={m}>{m}</option>{/each}
          </select>
        </label>
        <div class="pathbox">
          <span class="sr">{TEXT.path}</span>
          <ConsolePathBox
            bind:value={path}
            bind:method
            apiBase={ctx.apiBase}
            label={TEXT.path}
            placeholder={TEXT.pathPlaceholder}
            onkeydown={onPathKey}
            onchange={applyPathText}
            testid="console-path"
          />
        </div>
        <span class="hintwrap"><Hint text={TEXT.pathHint} label={TEXT.path} /></span>
        {#if sending}
          <button type="button" onclick={cancelSend} data-testid="console-cancel">{TEXT.cancel}</button>
        {/if}
        <button
          type="button"
          class="primary"
          onclick={requestSend}
          disabled={sending}
          aria-disabled={blockedBy !== null || path.trim() === ''}
          aria-describedby={blockedBy ? 'console-blocked' : undefined}
          title={TEXT.shortcutTitle}
          data-testid="console-send"
        >
          {sending ? TEXT.sending : TEXT.send}
        </button>
        <Hint text={TEXT.shortcutHint} label={TEXT.shortcutHintLabel} align="end" />
      </div>

      <div class="tools">
        <label class="examples">
          <span class="sr">{TEXT.examples}</span>
          <select onchange={pickExample} aria-label={TEXT.examples} data-testid="console-examples">
            <option value="">{TEXT.examplesPlaceholder}</option>
            {#each EXAMPLES as e, i (e.label)}<option value={String(i)}>{e.label}</option>{/each}
          </select>
        </label>
        <Hint text={TEXT.examplesHint} label={TEXT.examples} />
        <button type="button" onclick={copyCurl} data-testid="console-copy-curl">{TEXT.copyCurl}</button>
        <Hint text={TEXT.copyCurlHint} label={TEXT.copyCurl} />
        {#if copyNote}<span class="copynote" role="status" data-testid="console-copy-note">{copyNote}</span>{/if}
      </div>

      {#if blockedBy}
        <p id="console-blocked" class="blocked" role="alert" data-testid="console-blocked">
          {TEXT.blocked({ ndjson: mode === 'ndjson', line: blockedBy.line, column: blockedBy.column })}
        </p>
      {/if}
      {#if notice}<p class="notice" role="status" data-testid="console-notice">{notice}</p>{/if}

      <div class="bodybox">
        <div class="bodyhead">
          <span class="label">{TEXT.body}</span>
          <span class="kind">{TEXT.bodyKind({ ndjson: mode === 'ndjson' })}</span>
        </div>
        {#if hasBody}
          <JsonEditor
            bind:value={body}
            bind:valid={bodyValid}
            bind:error={bodyError}
            {mode}
            ariaLabel={TEXT.body}
            height="13rem"
            onsubmit={requestSend}
            {complete}
            testid="console-body"
          />
          {#if fieldsNote}<p class="fieldsnote" role="status" data-testid="console-fields-note">{TEXT.fieldsNote({ note: fieldsNote })}</p>{/if}
        {:else}
          <p class="nobody">{TEXT.bodyEmptyForHead}</p>
        {/if}
      </div>
    </section>

    <section class="response" aria-label={TEXT.responseRegion} aria-live="polite" data-testid="console-response-region">
      {#if sending}
        <p class="waiting" role="status">{TEXT.waiting}</p>
      {/if}
      {#if failure}
        <div data-testid="console-error"><ErrorView error={failure} compact /></div>
      {:else if response && sent}
        {@const cls = statusClass(response.status)}
        <div class="rhead">
          <span class="sent" data-testid="console-sent">{TEXT.sentLine({ method: sent.method, path: sent.path })}</span>
          <span class="badge-status {cls}" data-testid="console-status" data-class={cls}>
            {TEXT.status({ status: response.status, text: response.status_text ?? '' })}
          </span>
          <span class="meta" data-testid="console-took">{TEXT.took({ ms: response.took_ms })}</span>
          <span class="meta" data-testid="console-size">{TEXT.size({ size: formatBytes(response.body_bytes) })}</span>
          {#if shown}
            <button type="button" class="copy" onclick={() => void copy(shown.text)} data-testid="console-copy-response">{TEXT.copyResponse}</button>
          {/if}
        </div>
        {#if response.truncated}
          <p class="truncated" role="status" data-testid="console-truncated">{TEXT.truncated({ size: formatBytes(response.body_bytes) })}</p>
        {/if}
        {#if warnings.length > 0}
          <div class="warning" role="note" data-testid="console-warning">
            <strong>{TEXT.warningTitle}<Hint text={TEXT.warningHint} label={TEXT.warningTitle} /></strong>
            <ul>
              {#each warnings as w, i (i)}<li>{w}</li>{/each}
            </ul>
          </div>
        {/if}
        {#if headerList.length > 0}
          <details class="headers">
            <summary>{TEXT.headers({ count: headerList.length })}</summary>
            <dl data-testid="console-headers">
              {#each headerList as [k, v] (k)}
                <dt>{k}</dt>
                <dd>{v}</dd>
              {/each}
            </dl>
          </details>
        {/if}
        {#if shown}
          <JsonEditor
            value={shown.text}
            readOnly
            mode={shown.mode}
            ariaLabel={TEXT.responseLabel}
            height="min(26rem, 60vh)"
            testid="console-response"
          />
        {:else}
          <p class="nobody" data-testid="console-empty-body">{TEXT.emptyBody}</p>
        {/if}
      {/if}
    </section>
  </div>

  <aside class="aside">
    <ConsoleHistory
      {history}
      {saved}
      {suggestedName}
      {storageOk}
      onload={load}
      onremovehistory={removeFromHistory}
      onclearhistory={clearHistory}
      onsave={saveCurrent}
      onremovesaved={deleteSaved}
    />
  </aside>
</div>

{#if pending && preview}
  <ConfirmDialog
    title={TEXT.confirmTitle}
    tone="danger"
    confirmLabel={TEXT.confirmSend({ method: pending.method })}
    onconfirm={() => pending && void doSend({ method: pending.method, path: pending.path, body: pending.body }, true)}
    oncancel={() => (pending = null)}
  >
    <p data-testid="console-confirm-reason">{pending.reason === 'delete' ? TEXT.confirmDelete : TEXT.confirmDeleteByQuery}</p>
    <dl class="confirm">
      <dt>{TEXT.confirmMethod}</dt>
      <dd data-testid="console-confirm-method">{pending.method}</dd>
      <dt>{TEXT.confirmPath}</dt>
      <dd class="mono" data-testid="console-confirm-path">{pending.path}</dd>
      <dt>{TEXT.confirmBody}</dt>
      <dd>
        {#if pending.body.trim() === ''}
          <span class="muted">{TEXT.confirmNoBody}</span>
        {:else}
          <pre data-testid="console-confirm-body">{preview.text}{preview.cut ? '…' : ''}</pre>
          {#if preview.cut}<span class="muted">{TEXT.confirmCut}</span>{/if}
        {/if}
      </dd>
    </dl>
  </ConfirmDialog>
{/if}

<style>
  .console {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 16px;
    padding: 12px 16px 24px;
    align-content: start;
  }
  @media (min-width: 1000px) {
    .console {
      grid-template-columns: minmax(0, 1fr) 280px;
    }
  }
  .main {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
  }
  .request,
  .response {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .intro {
    margin: 0;
    color: var(--text-muted);
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }
  .method select {
    font-family: var(--mono);
    font-weight: 700;
    padding: 5px 8px;
  }
  .pathbox {
    flex: 1 1 240px;
    min-width: 0;
    display: flex;
  }
  .hintwrap {
    margin-left: -4px;
  }
  .tools {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }
  .examples select {
    max-width: 100%;
  }
  .copynote {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .blocked {
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--error);
    border-radius: 4px;
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
  }
  .fieldsnote {
    margin: 0;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .notice {
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface-2);
  }
  .bodybox {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .bodyhead {
    display: flex;
    gap: 10px;
    align-items: baseline;
    flex-wrap: wrap;
  }
  .label {
    font-weight: 600;
  }
  .kind {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .nobody {
    margin: 0;
    color: var(--text-muted);
  }
  .waiting {
    margin: 0;
    color: var(--text-muted);
  }
  .rhead {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 14px;
    align-items: center;
  }
  .sent {
    font-family: var(--mono);
    font-size: 12.5px;
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .badge-status {
    padding: 1px 9px;
    border-radius: 4px;
    font-weight: 700;
    color: #fff;
    background: var(--text-muted);
  }
  .badge-status.ok {
    background: #1f7a35;
  }
  .badge-status.redirect,
  .badge-status.client {
    background: #a85d00;
  }
  .badge-status.server {
    background: var(--error);
  }
  .meta {
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .copy {
    margin-left: auto;
  }
  .truncated {
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--warn);
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
  }
  .warning {
    padding: 8px 10px;
    border: 1px solid var(--warn);
    border-left-width: 5px;
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 16%, var(--surface));
  }
  .warning ul {
    margin: 4px 0 0;
    padding-left: 18px;
  }
  .headers summary {
    cursor: pointer;
    color: var(--text-muted);
  }
  .headers dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 2px 12px;
    margin: 6px 0 0;
    font-size: 12.5px;
  }
  .headers dt {
    font-family: var(--mono);
    color: var(--text-muted);
  }
  .headers dd {
    margin: 0;
    font-family: var(--mono);
    overflow-wrap: anywhere;
  }
  .aside {
    min-width: 0;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  dl.confirm {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 4px 12px;
    margin: 0;
  }
  dl.confirm dt {
    color: var(--text-muted);
  }
  dl.confirm dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  dl.confirm pre {
    margin: 0;
    max-height: 12rem;
    overflow: auto;
    padding: 6px 8px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 4px;
    font: 12px/1.5 var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
  }
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
</style>
