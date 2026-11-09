//! The live-change hub of one cache (one cluster, one cache key): the broadcast channel behind
//! `GET /api/c/{c}/events`, the ring buffer of recent events, and the subscriber bookkeeping
//! (ARCHITECTURE 5.5).
//!
//! Every new snapshot version is published as one `invalidate` message and, when the diff found
//! events, one `change` message; both carry the version as SSE id. The ring holds one record per
//! version, contiguous from `base_version` (exclusive) to the latest version, so a subscriber that
//! reconnects with `Last-Event-ID: L` is replayed exactly the versions after `L` when
//! `base_version <= L <= latest`, and gets a `reset` otherwise.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::{SseChange, SseError, SseHello, SseInvalidate, SseReset};
use tokio::sync::{Notify, broadcast};
use tokio::time::Instant;

use crate::diff::{Changed, SnapshotDiff};

/// Version records kept for replay.
pub const RING_RECORDS: usize = 500;
/// Total detailed events kept for replay (oldest records go first).
pub const RING_EVENTS: usize = 5000;
/// Subscribers of one hub (one user on one cluster: browser tabs). A hub whose identity many
/// people share (anonymous access) raises it with [`EventHub::set_max_subscribers`].
pub const MAX_SUBSCRIBERS: usize = 16;
/// Capacity of the live broadcast channel; a consumer that falls further behind gets a `reset`.
const CHANNEL_CAPACITY: usize = 256;

/// One SSE message, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseMessage {
    /// The SSE `event:` name: `hello`, `invalidate`, `change`, `reset`, or `error`.
    pub event: &'static str,
    /// The SSE `id:`; the snapshot version, absent for `hello` and `error`.
    pub id: Option<u64>,
    /// The JSON `data:`.
    pub data: String,
}

fn message<T: serde::Serialize>(
    event: &'static str,
    id: Option<u64>,
    payload: &T,
) -> Arc<SseMessage> {
    Arc::new(SseMessage {
        event,
        id,
        data: serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned()),
    })
}

/// What a live subscriber receives.
#[derive(Debug, Clone)]
pub enum Frame {
    Message(Arc<SseMessage>),
    /// The stream must end after delivering this error.
    End(Arc<SseMessage>),
}

struct Record {
    version: u64,
    changed: Changed,
    change: Option<Arc<SseMessage>>,
    events: usize,
}

struct Inner {
    ring: VecDeque<Record>,
    /// Continuity is provable for clients that hold a version `>= base_version`.
    base_version: u64,
    latest: Option<u64>,
    subscribers: usize,
    driver_running: bool,
    last_departure: Option<Instant>,
    ring_events: usize,
}

/// Why a subscription was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeError {
    TooMany,
}

/// The event hub of one cache.
pub struct EventHub {
    epoch: u64,
    inner: Mutex<Inner>,
    tx: broadcast::Sender<Frame>,
    wake: Notify,
    refresh_interval_ms: u64,
    max_subscribers: AtomicUsize,
}

impl EventHub {
    pub fn new(refresh_interval: Duration) -> Arc<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        // Unique per hub and per process start: wall clock mixed with a counter.
        let epoch =
            crate::snapshot::now_ms().unsigned_abs() << 8 ^ COUNTER.fetch_add(1, Ordering::Relaxed);
        Arc::new(Self {
            epoch,
            inner: Mutex::new(Inner {
                ring: VecDeque::new(),
                base_version: 0,
                latest: None,
                subscribers: 0,
                driver_running: false,
                last_departure: None,
                ring_events: 0,
            }),
            tx: broadcast::channel(CHANNEL_CAPACITY).0,
            wake: Notify::new(),
            refresh_interval_ms: u64::try_from(refresh_interval.as_millis()).unwrap_or(u64::MAX),
            max_subscribers: AtomicUsize::new(MAX_SUBSCRIBERS),
        })
    }

    /// Changes the number of streams this hub accepts (default [`MAX_SUBSCRIBERS`]); streams that
    /// are open stay open when the limit goes below their number.
    pub fn set_max_subscribers(&self, max: usize) {
        self.max_subscribers.store(max, Ordering::Relaxed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Live subscribers right now.
    pub fn subscriber_count(&self) -> usize {
        self.lock().subscribers
    }

    /// True while somebody listens, or somebody did within `linger` (so the ring stays
    /// continuous across a short reconnect).
    pub fn wants_events(&self, linger: Duration) -> bool {
        let inner = self.lock();
        inner.subscribers > 0 || inner.last_departure.is_some_and(|t| t.elapsed() < linger)
    }

    /// Wakes the refresh driver (after an invalidation).
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Resolves when [`EventHub::wake`] was called (or was called since the last wait).
    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    /// True while the driver should keep running; clears the driver flag when nobody listens.
    pub fn driver_should_continue(&self) -> bool {
        let mut inner = self.lock();
        if inner.subscribers == 0 {
            inner.driver_running = false;
        }
        inner.driver_running
    }

    /// Publishes version `version`, the result of diffing it against its predecessor.
    pub fn publish(&self, version: u64, taken_at: i64, diff: SnapshotDiff) {
        let invalidate = message(
            "invalidate",
            Some(version),
            &SseInvalidate {
                version,
                changed: diff.changed.sections(),
            },
        );
        let events = diff.events.len();
        let change = (events > 0 || !diff.omitted.is_empty()).then(|| {
            message(
                "change",
                Some(version),
                &SseChange {
                    version,
                    taken_at,
                    events: diff.events,
                    omitted: diff.omitted,
                },
            )
        });
        let mut inner = self.lock();
        inner.ring.push_back(Record {
            version,
            changed: diff.changed,
            change: change.clone(),
            events,
        });
        inner.ring_events += events;
        inner.latest = Some(version);
        while inner.ring.len() > 1
            && (inner.ring.len() > RING_RECORDS || inner.ring_events > RING_EVENTS)
        {
            if let Some(old) = inner.ring.pop_front() {
                inner.ring_events -= old.events;
                inner.base_version = old.version;
            }
        }
        // Sent under the lock: a subscriber that subscribes concurrently either sees this record
        // in its backlog or receives the frame, never both and never neither.
        let _ = self.tx.send(Frame::Message(invalidate));
        if let Some(change) = change {
            let _ = self.tx.send(Frame::Message(change));
        }
    }

    /// Continuity is lost at `version` (no previous snapshot, or nobody listened): forget the
    /// ring and tell live subscribers to reload.
    pub fn mark_gap(&self, version: u64, reason: &str) {
        ap_debug::emit(ap_debug::Level::Debug, "snapshot", "gap", |f| {
            f.u("version", version).str("reason", reason);
        });
        let mut inner = self.lock();
        inner.ring.clear();
        inner.ring_events = 0;
        inner.base_version = version;
        inner.latest = Some(version);
        if inner.subscribers > 0 {
            let reset = message(
                "reset",
                Some(version),
                &SseReset {
                    version,
                    reason: reason.to_owned(),
                },
            );
            let _ = self.tx.send(Frame::Message(reset));
        }
    }

    /// Ends every stream with an `error` message (credentials stopped working).
    pub fn end(&self, kind: &str, text: &str) {
        let error = message(
            "error",
            None,
            &SseError {
                kind: kind.to_owned(),
                message: text.to_owned(),
            },
        );
        let mut inner = self.lock();
        inner.driver_running = false;
        let _ = self.tx.send(Frame::End(error));
    }

    /// A `reset` message for the current version (a slow consumer lost frames).
    pub fn reset_message(&self, reason: &str) -> Arc<SseMessage> {
        let version = self.lock().latest.unwrap_or(0);
        message(
            "reset",
            Some(version),
            &SseReset {
                version,
                reason: reason.to_owned(),
            },
        )
    }

    /// Registers a subscriber. `last_event_id` is the raw `Last-Event-ID` header, if any.
    /// Returns the messages to send first and the receiver of everything published from now on.
    /// `start_driver` is true when the caller must start the refresh driver.
    pub fn subscribe(
        self: &Arc<Self>,
        last_event_id: Option<&str>,
    ) -> Result<Subscription, SubscribeError> {
        let mut inner = self.lock();
        if inner.subscribers >= self.max_subscribers.load(Ordering::Relaxed) {
            return Err(SubscribeError::TooMany);
        }
        let rx = self.tx.subscribe();
        inner.subscribers += 1;
        let start_driver = !inner.driver_running;
        inner.driver_running = true;

        let mut initial = vec![message(
            "hello",
            None,
            &SseHello {
                version: inner.latest,
                epoch: self.epoch,
                refresh_interval_ms: self.refresh_interval_ms,
            },
        )];
        let current = inner.latest;
        match (
            last_event_id.map(str::trim).filter(|s| !s.is_empty()),
            current,
        ) {
            // A new subscriber: the retained change events, so an event list has history.
            (None, _) => {
                for r in &inner.ring {
                    initial.extend(r.change.iter().cloned());
                }
            }
            (Some(raw), Some(current)) => match raw.parse::<u64>() {
                Ok(l) if l == current => {}
                Ok(l) if l < current && l >= inner.base_version => {
                    let mut changed = Changed::default();
                    for r in inner.ring.iter().filter(|r| r.version > l) {
                        changed = changed.union(r.changed);
                        initial.extend(r.change.iter().cloned());
                    }
                    initial.push(message(
                        "invalidate",
                        Some(current),
                        &SseInvalidate {
                            version: current,
                            changed: changed.sections(),
                        },
                    ));
                }
                _ => initial.push(message(
                    "reset",
                    Some(current),
                    &SseReset {
                        version: current,
                        reason: "the event history does not cover the reconnect".to_owned(),
                    },
                )),
            },
            // No snapshot yet: nothing can be proven.
            (Some(_), None) => initial.push(message(
                "reset",
                Some(0),
                &SseReset {
                    version: 0,
                    reason: "no snapshot yet".to_owned(),
                },
            )),
        }
        Ok(Subscription {
            initial,
            rx,
            start_driver,
            guard: SubGuard {
                hub: Arc::clone(self),
            },
        })
    }
}

/// A registered subscriber. Dropping the [`SubGuard`] unregisters it.
pub struct Subscription {
    pub initial: Vec<Arc<SseMessage>>,
    pub rx: broadcast::Receiver<Frame>,
    /// True when the caller must start the refresh driver.
    pub start_driver: bool,
    pub guard: SubGuard,
}

/// Unregisters a subscriber when dropped (client disconnect, stream end).
pub struct SubGuard {
    hub: Arc<EventHub>,
}

impl Drop for SubGuard {
    fn drop(&mut self) {
        {
            let mut inner = self.hub.lock();
            inner.subscribers = inner.subscribers.saturating_sub(1);
            inner.last_departure = Some(Instant::now());
        }
        // Lets an idle driver notice that nobody is left.
        self.hub.wake();
    }
}

#[cfg(test)]
mod tests {
    use ap_api::{ClusterEvent, EventSection};

    use super::*;

    fn hub() -> Arc<EventHub> {
        EventHub::new(Duration::from_secs(10))
    }

    fn diff_with(events: Vec<ClusterEvent>, changed: Changed) -> SnapshotDiff {
        SnapshotDiff {
            changed,
            events,
            omitted: Vec::new(),
        }
    }

    fn deleted(name: &str) -> ClusterEvent {
        ClusterEvent::IndexDeleted { name: name.into() }
    }

    fn indices() -> Changed {
        Changed {
            indices: true,
            ..Changed::default()
        }
    }

    fn kinds(msgs: &[Arc<SseMessage>]) -> Vec<(&'static str, Option<u64>)> {
        msgs.iter().map(|m| (m.event, m.id)).collect()
    }

    fn drain(rx: &mut broadcast::Receiver<Frame>) -> Vec<Arc<SseMessage>> {
        let mut out = Vec::new();
        while let Ok(Frame::Message(m) | Frame::End(m)) = rx.try_recv() {
            out.push(m);
        }
        out
    }

    #[test]
    fn publish_sends_invalidate_always_and_change_only_with_events() {
        let hub = hub();
        hub.mark_gap(1, "first");
        let mut sub = hub.subscribe(None).expect("subscribe");
        assert_eq!(kinds(&sub.initial), [("hello", None)]);
        let hello: SseHello = serde_json::from_str(&sub.initial[0].data).expect("json");
        assert_eq!(hello.version, Some(1));
        assert_eq!(hello.refresh_interval_ms, 10_000);

        hub.publish(2, 5, diff_with(vec![], Changed::default()));
        hub.publish(3, 6, diff_with(vec![deleted("a")], indices()));
        let got = drain(&mut sub.rx);
        assert_eq!(
            kinds(&got),
            [
                ("invalidate", Some(2)),
                ("invalidate", Some(3)),
                ("change", Some(3))
            ]
        );
        let inv: SseInvalidate = serde_json::from_str(&got[0].data).expect("json");
        assert!(inv.changed.is_empty());
        let inv: SseInvalidate = serde_json::from_str(&got[1].data).expect("json");
        assert_eq!(inv.changed, [EventSection::Indices]);
        let change: SseChange = serde_json::from_str(&got[2].data).expect("json");
        assert_eq!((change.version, change.taken_at), (3, 6));
        assert_eq!(change.events, [deleted("a")]);
    }

    #[test]
    fn new_subscriber_gets_the_retained_change_events() {
        let hub = hub();
        hub.mark_gap(1, "first");
        hub.publish(2, 0, diff_with(vec![deleted("a")], indices()));
        hub.publish(3, 0, diff_with(vec![], Changed::default()));
        hub.publish(4, 0, diff_with(vec![deleted("b")], indices()));
        let sub = hub.subscribe(None).expect("subscribe");
        assert_eq!(
            kinds(&sub.initial),
            [("hello", None), ("change", Some(2)), ("change", Some(4))]
        );
    }

    #[test]
    fn reconnect_replays_exactly_the_missed_versions() {
        let hub = hub();
        hub.mark_gap(1, "first");
        hub.publish(2, 0, diff_with(vec![deleted("a")], indices()));
        hub.publish(
            3,
            0,
            diff_with(
                vec![],
                Changed {
                    nodes: true,
                    ..Changed::default()
                },
            ),
        );
        hub.publish(4, 0, diff_with(vec![deleted("b")], indices()));

        // caught up: only hello
        let sub = hub.subscribe(Some("4")).expect("subscribe");
        assert_eq!(kinds(&sub.initial), [("hello", None)]);
        drop(sub);

        // missed 3 and 4: change of 4 plus one merged invalidate with the union of sections
        let sub = hub.subscribe(Some("2")).expect("subscribe");
        assert_eq!(
            kinds(&sub.initial),
            [
                ("hello", None),
                ("change", Some(4)),
                ("invalidate", Some(4))
            ]
        );
        let inv: SseInvalidate = serde_json::from_str(&sub.initial[2].data).expect("json");
        assert_eq!(inv.changed, [EventSection::Indices, EventSection::Nodes]);
        drop(sub);

        // base version is replayable too (the record after it is the first one kept)
        let sub = hub.subscribe(Some("1")).expect("subscribe");
        assert_eq!(sub.initial.len(), 4); // hello, change 2, change 4, invalidate
    }

    #[test]
    fn unprovable_reconnects_reset() {
        let hub = hub();
        // before any snapshot
        let sub = hub.subscribe(Some("5")).expect("subscribe");
        assert_eq!(kinds(&sub.initial), [("hello", None), ("reset", Some(0))]);
        drop(sub);

        hub.mark_gap(10, "first");
        hub.publish(11, 0, diff_with(vec![], Changed::default()));
        // ahead of the server (restart), garbage, and older than the ring
        for id in ["99", "abc", "-1", "9"] {
            let sub = hub.subscribe(Some(id)).expect("subscribe");
            assert_eq!(
                kinds(&sub.initial),
                [("hello", None), ("reset", Some(11))],
                "Last-Event-ID {id}"
            );
        }
    }

    #[test]
    fn a_gap_resets_live_subscribers_and_forgets_history() {
        let hub = hub();
        hub.mark_gap(1, "first");
        hub.publish(2, 0, diff_with(vec![deleted("a")], indices()));
        let mut sub = hub.subscribe(None).expect("subscribe");
        let _ = drain(&mut sub.rx);
        hub.mark_gap(7, "cache was released");
        let got = drain(&mut sub.rx);
        assert_eq!(kinds(&got), [("reset", Some(7))]);
        let reset: SseReset = serde_json::from_str(&got[0].data).expect("json");
        assert_eq!(reset.reason, "cache was released");
        // old history is gone, and a reconnect from before the gap resets
        let again = hub.subscribe(Some("2")).expect("subscribe");
        assert_eq!(kinds(&again.initial), [("hello", None), ("reset", Some(7))]);
        let fresh = hub.subscribe(None).expect("subscribe");
        assert_eq!(kinds(&fresh.initial), [("hello", None)]);
    }

    #[test]
    fn the_ring_is_bounded_and_replay_stays_provable_inside_it() {
        let hub = hub();
        hub.mark_gap(0, "first");
        for v in 1..=(RING_RECORDS as u64 + 50) {
            hub.publish(v, 0, diff_with(vec![], Changed::default()));
        }
        let latest = RING_RECORDS as u64 + 50;
        // within the ring
        let sub = hub
            .subscribe(Some(&(latest - 10).to_string()))
            .expect("subscribe");
        assert_eq!(
            kinds(&sub.initial).last(),
            Some(&("invalidate", Some(latest)))
        );
        drop(sub);
        // before the oldest retained record
        let sub = hub.subscribe(Some("3")).expect("subscribe");
        assert_eq!(kinds(&sub.initial)[1].0, "reset");
        drop(sub);

        // event volume bounds the ring too
        let hub = EventHub::new(Duration::from_secs(10));
        hub.mark_gap(0, "first");
        let big: Vec<ClusterEvent> = (0..400).map(|i| deleted(&format!("i{i}"))).collect();
        for v in 1..=20u64 {
            hub.publish(v, 0, diff_with(big.clone(), indices()));
        }
        let inner = hub.lock();
        assert!(inner.ring_events <= RING_EVENTS);
        assert!(inner.ring.len() >= 12);
    }

    #[test]
    fn subscriber_accounting_and_cap() {
        let hub = hub();
        assert!(!hub.wants_events(Duration::from_secs(60)));
        let mut subs = Vec::new();
        for i in 0..MAX_SUBSCRIBERS {
            let s = hub.subscribe(None).expect("subscribe");
            // only the first one starts the driver
            assert_eq!(s.start_driver, i == 0);
            subs.push(s);
        }
        assert_eq!(hub.subscriber_count(), MAX_SUBSCRIBERS);
        assert_eq!(hub.subscribe(None).err(), Some(SubscribeError::TooMany));
        assert!(hub.wants_events(Duration::ZERO));
        subs.clear();
        assert_eq!(hub.subscriber_count(), 0);
        // recently left: still wanted for the linger time, not with zero linger
        assert!(hub.wants_events(Duration::from_secs(60)));
        assert!(!hub.wants_events(Duration::ZERO));
        // the driver notices nobody is left, and a new subscriber starts a new one
        assert!(!hub.driver_should_continue());
        assert!(hub.subscribe(None).expect("subscribe").start_driver);
    }

    #[test]
    fn the_cap_can_be_raised_for_a_shared_identity() {
        let hub = hub();
        hub.set_max_subscribers(MAX_SUBSCRIBERS + 4);
        let subs: Vec<_> = (0..MAX_SUBSCRIBERS + 4)
            .map(|_| hub.subscribe(None).expect("subscribe"))
            .collect();
        assert_eq!(hub.subscribe(None).err(), Some(SubscribeError::TooMany));
        // Lowering it never closes what is open, it only refuses newcomers.
        hub.set_max_subscribers(1);
        assert_eq!(hub.subscriber_count(), subs.len());
        assert_eq!(hub.subscribe(None).err(), Some(SubscribeError::TooMany));
    }

    #[test]
    fn end_broadcasts_the_error_and_stops_the_driver() {
        let hub = hub();
        let mut sub = hub.subscribe(None).expect("subscribe");
        assert!(sub.start_driver);
        hub.end("unauthorized", "credentials were rejected");
        match sub.rx.try_recv() {
            Ok(Frame::End(m)) => {
                assert_eq!(m.event, "error");
                let e: SseError = serde_json::from_str(&m.data).expect("json");
                assert_eq!(e.kind, "unauthorized");
            }
            other => panic!("unexpected {other:?}"),
        }
        let next = hub.subscribe(None).expect("subscribe");
        assert!(next.start_driver);
    }
}
