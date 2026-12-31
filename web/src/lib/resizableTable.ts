import { MAX_WIDTH, MIN_WIDTH, clampWidth, loadWidths, resetAllWidths, saveWidths, stepWidth, type Widths } from './columnWidths';

/**
 * Resizable columns for a plain `<table>` (`use:resizableTable={{ id: 'threadpools' }}`), with the same handle, keys,
 * limits and storage (`ap.colw`) as the virtual table. Until the user sizes a column (or a stored width exists and the
 * table has rows) nothing changes: no colgroup, no fixed layout. Then every column is frozen at its drawn width
 * (`table-layout: fixed`, a `<colgroup>`), and the sized columns take the stored width. Columns are keyed by the
 * `data-col` of their `<th>` (the index when it has none).
 */
export interface ResizableOptions {
  id: string;
}

export function resizableTable(table: HTMLTableElement, options: ResizableOptions) {
  let id = options.id;
  let user: Widths = {};
  let colgroup: HTMLTableColElement | null = null;
  let bar: HTMLElement | null = null;
  let waitingForRows = false;
  let drag: { key: string; startX: number; startW: number; handle: HTMLElement; pointer: number } | null = null;
  let latestX = 0;
  let frame = 0;
  let busy = false;

  const headers = (): HTMLTableCellElement[] => Array.from(table.querySelectorAll<HTMLTableCellElement>('thead th[scope="col"]'));
  const keyOf = (th: HTMLElement, i: number): string => th.dataset['col'] ?? String(i);
  const handleOf = (th: HTMLElement): HTMLElement | null => th.querySelector<HTMLElement>(':scope > .rt-handle');
  const drawn = (th: HTMLElement): number => Math.round(th.getBoundingClientRect().width);
  const hasRows = (): boolean => (table.tBodies[0]?.rows.length ?? 0) > 0;
  const simple = (hs: HTMLTableCellElement[]): boolean => hs.length > 0 && hs.every((h) => h.colSpan === 1);

  function setValue(th: HTMLElement, key: string, px: number, label: string) {
    const h = handleOf(th);
    if (!h) return;
    h.setAttribute('aria-valuenow', String(px));
    h.setAttribute('aria-valuetext', `${label} column, ${px} pixels wide; arrow keys resize, Home resets`);
    void key;
  }

  function sync() {
    const hs = headers();
    hs.forEach((th, i) => {
      const key = keyOf(th, i);
      const label = (th.querySelector('button')?.textContent ?? th.textContent ?? key).trim();
      setValue(th, key, user[key] ?? drawn(th), label);
    });
  }

  function writeWidths() {
    const hs = headers();
    if (!colgroup) return;
    const cols = Array.from(colgroup.children) as HTMLTableColElement[];
    let sum = 0;
    hs.forEach((th, i) => {
      const w = cols[i]?.style.width ? parseFloat(cols[i]!.style.width) : drawn(th);
      sum += w;
    });
    table.style.width = `${sum}px`;
    table.style.minWidth = `${sum}px`;
  }

  function freeze() {
    if (colgroup) return;
    const hs = headers();
    if (!simple(hs) || !hasRows()) return;
    const natural = hs.map((th) => drawn(th));
    colgroup = document.createElement('colgroup');
    hs.forEach((th, i) => {
      const col = document.createElement('col');
      col.style.width = `${user[keyOf(th, i)] ?? natural[i]}px`;
      colgroup!.appendChild(col);
    });
    table.insertBefore(colgroup, table.firstChild);
    table.classList.add('rt-fixed');
    writeWidths();
  }

  function unfreeze() {
    colgroup?.remove();
    colgroup = null;
    table.classList.remove('rt-fixed');
    table.style.width = '';
    table.style.minWidth = '';
  }

  function refreeze() {
    unfreeze();
    if (Object.keys(user).length > 0) freeze();
  }

  function renderBar() {
    const show = Object.keys(user).length > 0;
    if (!show) {
      bar?.remove();
      bar = null;
      return;
    }
    if (bar || !table.parentElement) return;
    bar = document.createElement('div');
    bar.className = 'rt-bar';
    bar.setAttribute('role', 'status');
    const text = document.createElement('span');
    text.textContent = 'Column widths changed.';
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'rt-reset';
    button.dataset['testid'] = 'col-reset-all';
    button.textContent = 'Reset column widths';
    button.addEventListener('click', resetAll);
    bar.append(text, ' ', button);
    table.parentElement.insertBefore(bar, table);
  }

  function persist() {
    saveWidths(id, user);
    renderBar();
  }

  function setUser(key: string, px: number, save = true) {
    freeze();
    if (!colgroup) return;
    user = { ...user, [key]: px };
    const hs = headers();
    const i = hs.findIndex((th, n) => keyOf(th, n) === key);
    const col = colgroup.children[i] as HTMLElement | undefined;
    if (col) col.style.width = `${px}px`;
    writeWidths();
    if (save) persist();
  }

  function resetOne(key: string) {
    if (user[key] === undefined) return;
    const { [key]: _gone, ...rest } = user;
    user = rest;
    persist();
    refreeze();
    sync();
  }

  function resetAll() {
    user = {};
    resetAllWidths(id);
    renderBar();
    unfreeze();
    sync();
  }

  function startDrag(e: PointerEvent, th: HTMLElement, key: string) {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const handle = e.currentTarget as HTMLElement;
    freeze();
    if (!colgroup) return;
    try {
      handle.setPointerCapture(e.pointerId);
    } catch {
      // a pointer that cannot be captured still drags while it stays over the handle
    }
    drag = { key, startX: e.clientX, startW: drawn(th), handle, pointer: e.pointerId };
    latestX = e.clientX;
    table.classList.add('rt-resizing');
  }

  function moveDrag(e: PointerEvent) {
    if (!drag) return;
    latestX = e.clientX;
    if (frame) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      if (drag) setUser(drag.key, clampWidth(drag.startW + latestX - drag.startX), false);
    });
  }

  function endDrag(commit: boolean, restore: Widths) {
    const d = drag;
    if (!d) return;
    drag = null;
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    table.classList.remove('rt-resizing');
    if (commit && latestX !== d.startX) setUser(d.key, clampWidth(d.startW + latestX - d.startX), false);
    if (commit) persist();
    else {
      user = restore;
      refreeze();
    }
    sync();
    try {
      if (d.handle.hasPointerCapture(d.pointer)) d.handle.releasePointerCapture(d.pointer);
    } catch {
      // already released
    }
  }

  function addHandle(th: HTMLTableCellElement, i: number) {
    if (handleOf(th)) return;
    const key = keyOf(th, i);
    if (getComputedStyle(th).position === 'static') th.classList.add('rt-th');
    const h = document.createElement('div');
    h.className = 'rt-handle';
    h.setAttribute('role', 'separator');
    h.setAttribute('aria-orientation', 'vertical');
    h.tabIndex = 0;
    h.setAttribute('aria-valuemin', String(MIN_WIDTH));
    h.setAttribute('aria-valuemax', String(MAX_WIDTH));
    h.setAttribute('aria-valuenow', String(drawn(th)));
    h.setAttribute('aria-roledescription', 'column resize handle');
    h.dataset['testid'] = `col-resize-${key}`;
    let before: Widths = {};
    h.addEventListener('pointerdown', (e) => {
      before = user;
      startDrag(e, th, keyOf(th, headers().indexOf(th)));
    });
    h.addEventListener('pointermove', moveDrag);
    h.addEventListener('pointerup', () => endDrag(true, before));
    h.addEventListener('pointercancel', () => endDrag(false, before));
    h.addEventListener('lostpointercapture', () => endDrag(false, before));
    h.addEventListener('click', (e) => e.stopPropagation());
    h.addEventListener('dblclick', () => resetOne(keyOf(th, headers().indexOf(th))));
    h.addEventListener('focus', sync);
    h.addEventListener('keydown', (e) => {
      const k = keyOf(th, headers().indexOf(th));
      if (drag && e.key === 'Escape') {
        e.preventDefault();
        endDrag(false, before);
      } else if (e.key === 'Home') {
        e.preventDefault();
        resetOne(k);
      } else if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
        e.preventDefault();
        freeze();
        setUser(k, stepWidth(user[k] ?? drawn(th), e.key === 'ArrowLeft' ? -1 : 1, e.shiftKey));
        sync();
      }
    });
    th.appendChild(h);
  }

  function scan() {
    if (busy) return;
    busy = true;
    try {
      const hs = headers();
      if (colgroup && colgroup.children.length !== hs.length) unfreeze();
      if (simple(hs)) hs.forEach(addHandle);
      if (!colgroup && Object.keys(user).length > 0 && hasRows() && waitingForRows) {
        waitingForRows = false;
        freeze();
      }
      sync();
      renderBar();
    } finally {
      busy = false;
    }
  }

  function load() {
    user = loadWidths(id);
    waitingForRows = Object.keys(user).length > 0;
    scan();
  }

  const observer = new MutationObserver(() => {
    // The observer fires for our own changes too; scan is idempotent and cheap (a table has a handful of headers).
    observer.disconnect();
    scan();
    observe();
  });
  function observe() {
    observer.observe(table, { childList: true, subtree: true });
  }

  load();
  observe();

  return {
    update(next: ResizableOptions) {
      if (next.id === id) return;
      id = next.id;
      unfreeze();
      load();
    },
    destroy() {
      observer.disconnect();
      if (frame) cancelAnimationFrame(frame);
      unfreeze();
      bar?.remove();
      table.querySelectorAll('.rt-handle').forEach((h) => h.remove());
    },
  };
}
