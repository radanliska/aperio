/**
 * Reactive side of the live event stream of one cluster: owns the `EventStreamClient`, exposes
 * its connection state, keeps the capped event log (with pause/resume) and the unseen counter.
 * Created by `ClusterContext` (`ctx.live`); the Events tab, the top bar indicator and the tab
 * badge read from it. The invalidation fan-out lives in `ClusterContext`, which passes the
 * callbacks in.
 */
import type { EventSection } from '../api-types/EventSection';
import type { SseHello } from '../api-types/SseHello';
import {
  EventLog,
  EVENT_CAP,
  entriesOfChange,
  markerEntry,
  type EventEntry,
} from './events-model';
import {
  EventStreamClient,
  eventsUrl,
  type ConnectionState,
  type StreamOptions,
  type StreamReason,
} from './eventstream';

export interface LiveEventsOptions {
  /** `api/c/<id>`. */
  apiBase: string;
  onInvalidate(sections: readonly EventSection[], version: number | null, full: boolean): void;
  onFirstHello(hello: SseHello): void;
  /** Called after every connection state change. */
  onState(): void;
  /** Our session is gone: the caller goes to the login screen. */
  onAuthLost(): void;
  /** The cluster needs credentials (401 `cluster_unauthenticated`): the caller shows its sign-in. */
  onClusterAuthLost?(): void;
  /** Test hooks: fake EventSource, probe, timers' randomness. */
  stream?: Partial<StreamOptions>;
  cap?: number;
}

export class LiveEvents {
  connection = $state<ConnectionState>('off');
  reason = $state<StreamReason | null>('disabled');
  /** Visible log, oldest first (the view shows it newest first). */
  entries = $state.raw<readonly EventEntry[]>([]);
  paused = $state(false);
  /** Entries buffered while paused. */
  pending = $state(0);
  /** Entries that arrived while the Events tab was not shown. */
  unseen = $state(0);

  private readonly log: EventLog;
  private readonly client: EventStreamClient;
  private seq = 0;
  private viewing = false;
  private hidden = false;
  private hiddenNew = 0;
  private baseTitle: string | null = null;

  constructor(opts: LiveEventsOptions) {
    this.log = new EventLog(opts.cap ?? EVENT_CAP);
    this.client = new EventStreamClient(
      {
        onState: (state, reason) => {
          this.connection = state;
          this.reason = reason;
          opts.onState();
        },
        onInvalidate: (sections, version, full) => opts.onInvalidate(sections, version, full),
        onFirstHello: (h) => opts.onFirstHello(h),
        onChange: (change, backlog) => {
          const list = entriesOfChange(change, () => ++this.seq);
          this.log.add(list);
          this.sync();
          this.noteNew(list.length, backlog);
        },
        onHistoryLost: (text) => {
          this.log.add([markerEntry(++this.seq, Date.now(), text)]);
          this.sync();
          this.noteNew(1, false);
        },
        onAuthLost: () => opts.onAuthLost(),
        onClusterAuthLost: () => opts.onClusterAuthLost?.(),
      },
      { url: eventsUrl(opts.apiBase), ...opts.stream },
    );
  }

  /** Opens the stream (or retries after an error stop). */
  start(): void {
    this.client.start();
  }

  stop(reason: StreamReason = 'disabled'): void {
    this.client.stop(reason);
    this.restoreTitle();
  }

  /** Tab visibility: a long-hidden tab closes the stream, showing it again reopens it. */
  setHidden(hidden: boolean): void {
    this.hidden = hidden;
    this.client.setHidden(hidden);
    if (!hidden) this.restoreTitle();
  }

  /** The Events tab is on screen: nothing counts as unseen meanwhile. */
  setViewing(viewing: boolean): void {
    this.viewing = viewing;
    if (viewing) this.unseen = 0;
  }

  pause(): void {
    this.log.pause();
    this.sync();
  }

  resume(): void {
    this.log.resume();
    this.sync();
  }

  clear(): void {
    this.log.clear();
    this.unseen = 0;
    this.sync();
  }

  private sync(): void {
    this.entries = this.log.entries;
    this.paused = this.log.paused;
    this.pending = this.log.pending;
  }

  private noteNew(n: number, backlog: boolean): void {
    if (n === 0 || backlog) return;
    if (!this.viewing) this.unseen += n;
    if (this.hidden && typeof document !== 'undefined') {
      this.hiddenNew += n;
      this.baseTitle ??= document.title;
      document.title = `(${this.hiddenNew > 99 ? '99+' : this.hiddenNew}) ${this.baseTitle}`;
    }
  }

  private restoreTitle(): void {
    this.hiddenNew = 0;
    if (this.baseTitle !== null && typeof document !== 'undefined') document.title = this.baseTitle;
    this.baseTitle = null;
  }
}
