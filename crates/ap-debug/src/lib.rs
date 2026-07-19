//! Extended debug mode: structured diagnostics that are off by default, cost one relaxed atomic
//! load per call site while off, and never carry secrets (ARCHITECTURE 5.26).
//!
//! - **Switch:** one process-wide atomic level ([`level`], [`on`]). [`enable`] allocates the ring
//!   buffers, [`disable`] drops them.
//! - **Events:** [`emit`] builds one JSON object per event (timestamp, level, category, event,
//!   request id, cluster, user, and the call site's fields) only when the level asks for it. The
//!   call site fills a [`Fields`], whose setters redact every string and value
//!   ([`redact`]). Events go to the sink (stderr by default) and into the ring buffer.
//! - **Context:** a request-scoped [`Ctx`] (task local) gives events the request id and lets deep
//!   code (the Elasticsearch client) say which cluster and user a call belongs to.
//! - **Bundle:** [`bundle_parts`] returns the held events; [`summary::summarize`] derives the
//!   counts of errors and the slowest calls from them.

use std::future::Future;
use std::io::Write;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Map, Number, Value};

pub mod clock;
pub mod process;
pub mod redact;
pub mod ring;
pub mod summary;

use ring::Ring;

/// Verbosity. `Off` costs one atomic load per call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Level {
    Off = 0,
    Debug = 1,
    Trace = 2,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    fn from_u8(n: u8) -> Self {
        match n {
            0 => Self::Off,
            1 => Self::Debug,
            _ => Self::Trace,
        }
    }

    /// The value of `APERIO_DEBUG` / `--debug`: `1`, `true`, `yes`, `on`, `debug` switch it on at
    /// `debug`, `trace` at `trace`, and `0`, `false`, `no`, `off` (or nothing) switch it off.
    pub fn parse_switch(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" | "debug" => Ok(Self::Debug),
            "trace" => Ok(Self::Trace),
            "" | "0" | "false" | "no" | "off" => Ok(Self::Off),
            other => Err(format!(
                "unknown debug level {other:?}: use debug, trace, or off"
            )),
        }
    }

    /// `debug.level` of the config file: `debug` or `trace` only.
    pub fn parse_configured(text: &str) -> Option<Self> {
        match text {
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }
}

static LEVEL: AtomicU8 = AtomicU8::new(0);

/// The level in force.
#[inline]
pub fn level() -> Level {
    Level::from_u8(LEVEL.load(Ordering::Relaxed))
}

/// True while debug mode is on at any level: the check every call site starts with.
#[inline]
pub fn on() -> bool {
    LEVEL.load(Ordering::Relaxed) != 0
}

/// True while the level is `trace`.
#[inline]
pub fn trace_on() -> bool {
    LEVEL.load(Ordering::Relaxed) >= Level::Trace as u8
}

/// True when events of `level` are recorded.
#[inline]
pub fn enabled_at(level: Level) -> bool {
    let current = LEVEL.load(Ordering::Relaxed);
    current != 0 && current >= level as u8
}

struct Core {
    buffer_mb: u32,
    server: Option<Ring>,
    client: Option<Ring>,
    started_ms: i64,
    deadline_ms: Option<i64>,
    generation: u64,
}

impl Core {
    const fn new() -> Self {
        Self {
            buffer_mb: 8,
            server: None,
            client: None,
            started_ms: 0,
            deadline_ms: None,
            generation: 0,
        }
    }
}

static CORE: Mutex<Core> = Mutex::new(Core::new());
type Sink = Box<dyn Write + Send>;
static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static BOOT: OnceLock<Instant> = OnceLock::new();

fn core() -> std::sync::MutexGuard<'static, Core> {
    CORE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the process clock behind [`uptime`]. Call once at startup; later calls do nothing.
pub fn init_clock() {
    BOOT.get_or_init(Instant::now);
}

/// Time since [`init_clock`] (or the first call of this function).
pub fn uptime() -> Duration {
    BOOT.get_or_init(Instant::now).elapsed()
}

/// Sets the size of the ring buffers (`debug.buffer_mb`); takes effect at the next [`enable`].
pub fn configure(buffer_mb: u32) {
    core().buffer_mb = buffer_mb.clamp(1, 1024);
}

/// Replaces where event lines are written (default: stderr). `None` restores the default.
pub fn set_sink(sink: Option<Sink>) {
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = sink;
}

/// Switches debug mode on at `level` (not `Off`), allocating the ring buffers when it was off,
/// and returns the generation of this switch-on (for [`disable_if_generation`]). `auto_off`
/// sets the deadline [`status`] reports and [`expire_if_due`] enforces. When it is already on,
/// only the level and the deadline change; the buffers are kept.
pub fn enable(level: Level, auto_off: Option<Duration>) -> u64 {
    let level = if level == Level::Off {
        Level::Debug
    } else {
        level
    };
    let mut core = core();
    if core.server.is_none() {
        let bytes = core.buffer_mb as usize * 1024 * 1024;
        core.server = Some(Ring::new(bytes));
        core.client = Some(Ring::new((bytes / 4).max(256 * 1024)));
        core.started_ms = clock::now_ms();
    }
    core.generation += 1;
    core.deadline_ms = auto_off
        .map(|d| clock::now_ms().saturating_add(i64::try_from(d.as_millis()).unwrap_or(i64::MAX)));
    LEVEL.store(level as u8, Ordering::Relaxed);
    core.generation
}

/// Switches debug mode off and drops the ring buffers.
pub fn disable() {
    LEVEL.store(0, Ordering::Relaxed);
    let mut core = core();
    core.server = None;
    core.client = None;
    core.deadline_ms = None;
    core.started_ms = 0;
}

/// [`disable`], but only when no newer [`enable`] happened since `generation` was handed out
/// (the timer of an earlier switch-on must not end a later one). True when it switched off.
pub fn disable_if_generation(generation: u64) -> bool {
    if core().generation != generation {
        return false;
    }
    emit(Level::Debug, "debug", "disabled", |f| {
        f.str("reason", "auto_off");
    });
    disable();
    true
}

/// Switches off when the auto-off deadline has passed. Cheap; [`status`] calls it.
pub fn expire_if_due() -> bool {
    let due = {
        let core = core();
        core.server.is_some() && core.deadline_ms.is_some_and(|d| clock::now_ms() >= d)
    };
    if due {
        emit(Level::Debug, "debug", "disabled", |f| {
            f.str("reason", "auto_off");
        });
        disable();
    }
    due
}

/// What the status endpoint reports.
#[derive(Debug, Clone)]
pub struct Status {
    pub level: Level,
    pub started_ms: Option<i64>,
    pub remaining: Option<Duration>,
    pub buffer_events: u64,
    pub buffer_bytes: u64,
    pub buffer_capacity_bytes: u64,
    pub dropped_events: u64,
    pub browser_events: u64,
}

/// The current state of debug mode (applies a due auto-off first).
pub fn status() -> Status {
    expire_if_due();
    let core = core();
    let level = level();
    let now = clock::now_ms();
    Status {
        level,
        started_ms: (level != Level::Off).then_some(core.started_ms),
        remaining: core
            .deadline_ms
            .map(|d| Duration::from_millis(u64::try_from((d - now).max(0)).unwrap_or(0))),
        buffer_events: core.server.as_ref().map_or(0, |r| r.len() as u64),
        buffer_bytes: core.server.as_ref().map_or(0, |r| r.bytes() as u64),
        buffer_capacity_bytes: core.server.as_ref().map_or(0, |r| r.capacity() as u64),
        dropped_events: core.server.as_ref().map_or(0, Ring::dropped),
        browser_events: core.client.as_ref().map_or(0, |r| r.len() as u64),
    }
}

/// The held events, oldest first: the server's, then the browser's.
pub fn bundle_parts() -> (Vec<String>, Vec<String>) {
    let core = core();
    (
        core.server.as_ref().map(Ring::snapshot).unwrap_or_default(),
        core.client.as_ref().map(Ring::snapshot).unwrap_or_default(),
    )
}

/// Stores one already redacted browser event (a JSON line). False while debug mode is off.
pub fn push_client(line: String) -> bool {
    let mut core = core();
    match core.client.as_mut() {
        Some(ring) => {
            ring.push(line);
            true
        }
        None => false,
    }
}

/// A coarse category for a transport failure message (`timeout`, `tls`, `dns`, `refused`,
/// `reset`, `body`, `connect`, `unavailable`), so the counts of failures do not depend on the
/// wording of the message.
pub fn net_error_category(message: &str) -> &'static str {
    let m = message.to_ascii_lowercase();
    if m.contains("timed out") || m.contains("timeout") {
        "timeout"
    } else if m.contains("certificate") || m.contains("tls") || m.contains("handshake") {
        "tls"
    } else if m.contains("dns")
        || m.contains("lookup")
        || m.contains("resolve")
        || m.contains("nodename")
        || m.contains("name or service")
    {
        "dns"
    } else if m.contains("refused") {
        "refused"
    } else if m.contains("reset") || m.contains("broken pipe") {
        "reset"
    } else if m.starts_with("connection broke") {
        "body"
    } else if m.contains("connect") {
        "connect"
    } else {
        "unavailable"
    }
}

// ---- request context ----

static NEXT_RID: AtomicU64 = AtomicU64::new(1);

/// Per-request context: the request id, and what deep code learns along the way (cluster, user,
/// cache outcome, Elasticsearch call totals, notes of the handler).
pub struct Ctx {
    rid: String,
    inner: Mutex<CtxInner>,
}

#[derive(Default)]
struct CtxInner {
    cluster: Option<String>,
    user: Option<String>,
    cache: Option<&'static str>,
    es_calls: u32,
    es_ms: f64,
    notes: Map<String, Value>,
}

tokio::task_local! {
    static CTX: Arc<Ctx>;
}

/// A new context with a fresh request id.
pub fn new_ctx() -> Arc<Ctx> {
    let n = NEXT_RID.fetch_add(1, Ordering::Relaxed);
    let boot = (clock::now_ms() as u64) & 0xffff;
    Arc::new(Ctx {
        rid: format!("{boot:04x}-{n:x}"),
        inner: Mutex::new(CtxInner::default()),
    })
}

/// Runs `fut` with `ctx` as the current context.
pub async fn scope<F: Future>(ctx: Arc<Ctx>, fut: F) -> F::Output {
    CTX.scope(ctx, fut).await
}

/// `fut` run under the context of the caller (for a task that is spawned and so would lose it).
pub fn with_current<F: Future>(fut: F) -> impl Future<Output = F::Output> {
    let ctx = current();
    async move {
        match ctx {
            Some(ctx) => CTX.scope(ctx, fut).await,
            None => fut.await,
        }
    }
}

/// The context of the running request, when there is one.
pub fn current() -> Option<Arc<Ctx>> {
    CTX.try_with(Arc::clone).ok()
}

fn with_ctx(f: impl FnOnce(&mut CtxInner)) {
    if !on() {
        return;
    }
    if let Some(ctx) = current() {
        f(&mut ctx.inner.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

/// Names the cluster the request is about (see [`cluster_label`]).
pub fn set_cluster(cluster: &str) {
    with_ctx(|c| {
        if c.cluster.is_none() {
            c.cluster = Some(cluster_label(cluster));
        }
    });
}

/// Names the user the request runs as. A user name is data the operator already sees in the
/// directory and in Elasticsearch's own logs; the password never comes here.
pub fn set_user(user: &str) {
    with_ctx(|c| c.user = Some(redact::text(user, 128)));
}

/// How the snapshot cache answered (`hit`, `refreshed`, `coalesced`, `too_soon`, `stale`).
pub fn note_cache(outcome: &'static str) {
    with_ctx(|c| c.cache = Some(outcome));
}

/// A fact about the request that its closing event reports (rows returned, matched count, ...).
pub fn note(key: &'static str, value: impl Into<Value>) {
    if !on() {
        return;
    }
    let value = value.into();
    with_ctx(|c| {
        c.notes.insert(key.to_owned(), value);
    });
}

/// Counts one Elasticsearch call of `ms` milliseconds against the request.
pub fn note_es_call(ms: f64) {
    with_ctx(|c| {
        c.es_calls += 1;
        c.es_ms += ms;
    });
}

impl Ctx {
    pub fn rid(&self) -> &str {
        &self.rid
    }

    /// Adds what the request learned (cluster, user, cache outcome, call totals, notes) to the
    /// fields of its closing event.
    pub fn finish_fields(&self, f: &mut Fields) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = inner.cache {
            f.str("cache", cache);
        }
        if inner.es_calls > 0 {
            f.u("es_calls", u64::from(inner.es_calls));
            f.f("es_ms", inner.es_ms);
        }
        for (key, value) in &inner.notes {
            f.map.insert(key.clone(), value.clone());
        }
    }
}

/// A short, stable label for a cluster address: the id of a predefined cluster, and
/// `manual-<hash>` for a typed URL (its `m.<token>` is never shown).
pub fn cluster_label(cluster: &str) -> String {
    if cluster.starts_with("m.") {
        let mut hash: u32 = 0x811c_9dc5;
        for b in cluster.bytes() {
            hash ^= u32::from(b);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        format!("manual-{hash:08x}")
    } else {
        redact::text(cluster, 64)
    }
}

// ---- events ----

/// The fields of one event. Every setter redacts: strings are masked and cut, values are
/// walked. Keys are static names chosen by the call site.
pub struct Fields<'a> {
    map: &'a mut Map<String, Value>,
}

impl Fields<'_> {
    fn put(&mut self, key: &'static str, value: Value) -> &mut Self {
        debug_assert!(
            !redact::is_secret_key(key),
            "an event field must not be named like a secret: {key}"
        );
        self.map.insert(key.to_owned(), value);
        self
    }

    /// A string, masked and cut to 1024 characters.
    pub fn str(&mut self, key: &'static str, value: &str) -> &mut Self {
        self.put(key, Value::String(redact::text(value, redact::MAX_STRING)))
    }

    /// A string, masked and cut to `max` characters.
    pub fn text(&mut self, key: &'static str, value: &str, max: usize) -> &mut Self {
        self.put(key, Value::String(redact::text(value, max)))
    }

    pub fn opt_str(&mut self, key: &'static str, value: Option<&str>) -> &mut Self {
        match value {
            Some(v) => self.str(key, v),
            None => self,
        }
    }

    pub fn u(&mut self, key: &'static str, value: u64) -> &mut Self {
        self.put(key, Value::from(value))
    }

    pub fn i(&mut self, key: &'static str, value: i64) -> &mut Self {
        self.put(key, Value::from(value))
    }

    /// A number rounded to two decimals.
    pub fn f(&mut self, key: &'static str, value: f64) -> &mut Self {
        let rounded = (value * 100.0).round() / 100.0;
        let number = Number::from_f64(rounded).map_or(Value::Null, Value::Number);
        self.put(key, number)
    }

    pub fn b(&mut self, key: &'static str, value: bool) -> &mut Self {
        self.put(key, Value::Bool(value))
    }

    /// A duration in milliseconds, two decimals.
    pub fn ms(&mut self, key: &'static str, value: Duration) -> &mut Self {
        self.f(key, value.as_secs_f64() * 1000.0)
    }

    /// A JSON value, redacted (secret-looking keys lose their value) and replaced by a size note
    /// when it serializes to more than 8 KiB.
    pub fn value(&mut self, key: &'static str, mut value: Value) -> &mut Self {
        redact::value(&mut value);
        let size = value.to_string().len();
        if size > 8 * 1024 {
            value = serde_json::json!({ "truncated_bytes": size });
        }
        self.put(key, value)
    }
}

/// Longest event line kept; a longer one is replaced by a marker.
const MAX_LINE: usize = 16 * 1024;

/// Records one event when the level is on at `level`: `cat` and `ev` name it (`es` / `call`),
/// `build` fills its fields and runs only then.
pub fn emit(level: Level, cat: &'static str, ev: &'static str, build: impl FnOnce(&mut Fields)) {
    if enabled_at(level) {
        emit_inner(level, cat, ev, build, true);
    }
}

fn emit_inner(
    level: Level,
    cat: &'static str,
    ev: &'static str,
    build: impl FnOnce(&mut Fields),
    blocking: bool,
) {
    let now = clock::now_ms();
    let mut map = Map::new();
    map.insert("ts".to_owned(), Value::String(clock::rfc3339(now)));
    map.insert("t".to_owned(), Value::from(now));
    map.insert("lvl".to_owned(), Value::String(level.as_str().to_owned()));
    map.insert("cat".to_owned(), Value::String(cat.to_owned()));
    map.insert("ev".to_owned(), Value::String(ev.to_owned()));
    if let Some(ctx) = current() {
        map.insert("rid".to_owned(), Value::String(ctx.rid.clone()));
        let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cluster) = &inner.cluster {
            map.insert("cluster".to_owned(), Value::String(cluster.clone()));
        }
        if let Some(user) = &inner.user {
            map.insert("user".to_owned(), Value::String(user.clone()));
        }
    }
    build(&mut Fields { map: &mut map });
    let mut line = Value::Object(map).to_string();
    if line.len() > MAX_LINE {
        line = format!(
            r#"{{"ts":"{}","t":{now},"lvl":"{}","cat":"{cat}","ev":"{ev}","truncated_bytes":{}}}"#,
            clock::rfc3339(now),
            level.as_str(),
            line.len()
        );
    }
    write_sink(&line, blocking);
    let pushed = if blocking {
        let mut core = core();
        core.server.as_mut().map(|r| r.push(line)).is_some()
    } else {
        match CORE.try_lock() {
            Ok(mut core) => core.server.as_mut().map(|r| r.push(line)).is_some(),
            Err(_) => false,
        }
    };
    let _ = pushed;
}

fn write_sink(line: &str, blocking: bool) {
    let mut guard = if blocking {
        SINK.lock().unwrap_or_else(|e| e.into_inner())
    } else {
        match SINK.try_lock() {
            Ok(g) => g,
            Err(_) => return,
        }
    };
    let mut out = String::with_capacity(line.len() + 1);
    out.push_str(line);
    out.push('\n');
    match guard.as_mut() {
        Some(sink) => {
            let _ = sink.write_all(out.as_bytes());
        }
        None => {
            let _ = std::io::stderr().lock().write_all(out.as_bytes());
        }
    }
}

/// Chains a panic hook that records the panic as an event while debug mode is on (the previous
/// hook still runs). Never blocks: it uses `try_lock`, so a panic while a lock is held cannot
/// deadlock the hook.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if on() {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_default();
            let location = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_default();
            emit_inner(
                Level::Debug,
                "process",
                "panic",
                |f| {
                    f.text("message", &message, 500).str("location", &location);
                },
                false,
            );
        }
        previous(info);
    }));
}

/// For tests of other crates: the debug state is process-wide, so tests that switch it hold this
/// lock for their whole run.
#[doc(hidden)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// For tests of other crates: replaces the sink with a capture and returns it.
#[doc(hidden)]
pub fn capture_sink() -> CaptureSink {
    let capture = CaptureSink::default();
    set_sink(Some(Box::new(capture.clone())));
    capture
}

/// What [`capture_sink`] collects.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct CaptureSink(Arc<Mutex<Vec<u8>>>);

impl CaptureSink {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }
}

impl Write for CaptureSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn serial() -> std::sync::MutexGuard<'static, ()> {
        test_lock()
    }

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn nothing_happens_while_off() {
        let _g = serial();
        disable();
        let called = std::cell::Cell::new(false);
        emit(Level::Debug, "t", "e", |_| called.set(true));
        assert!(!called.get(), "the builder must not run while off");
        assert!(!on() && !trace_on() && level() == Level::Off);
        let (server, client) = bundle_parts();
        assert!(server.is_empty() && client.is_empty());
        assert!(!push_client("x".into()));
    }

    #[test]
    fn the_level_decides_which_events_are_recorded() {
        let _g = serial();
        let capture = Capture::default();
        set_sink(Some(Box::new(capture.clone())));
        enable(Level::Debug, None);
        emit(Level::Debug, "t", "seen", |f| {
            f.u("n", 1);
        });
        emit(Level::Trace, "t", "hidden", |_| {});
        enable(Level::Trace, None);
        emit(Level::Trace, "t", "now_seen", |_| {});
        let text = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("\"ev\":\"seen\"") && text.contains("now_seen"));
        assert!(!text.contains("hidden"));
        assert_eq!(bundle_parts().0.len(), 2, "re-enabling keeps the buffer");
        disable();
        set_sink(None);
    }

    #[test]
    fn disabling_drops_the_buffers() {
        let _g = serial();
        set_sink(Some(Box::new(Capture::default())));
        enable(Level::Debug, None);
        emit(Level::Debug, "t", "e", |_| {});
        assert_eq!(status().buffer_events, 1);
        assert!(push_client("{}".into()));
        disable();
        let s = status();
        assert_eq!(
            (s.buffer_events, s.buffer_bytes, s.browser_events),
            (0, 0, 0)
        );
        assert!(bundle_parts().0.is_empty());
        set_sink(None);
    }

    #[test]
    fn the_buffer_is_bounded_by_configuration() {
        let _g = serial();
        set_sink(Some(Box::new(Capture::default())));
        configure(1);
        enable(Level::Debug, None);
        for i in 0..20_000u64 {
            emit(Level::Debug, "t", "fill", |f| {
                f.u("i", i).str("pad", &"x".repeat(200));
            });
        }
        let s = status();
        assert!(s.buffer_bytes <= 1024 * 1024, "{}", s.buffer_bytes);
        assert!(s.dropped_events > 0 && s.buffer_events > 100);
        let newest = bundle_parts().0.pop().unwrap();
        assert!(newest.contains("\"i\":19999"));
        disable();
        configure(8);
        set_sink(None);
    }

    #[test]
    fn auto_off_expires() {
        let _g = serial();
        set_sink(Some(Box::new(Capture::default())));
        enable(Level::Debug, Some(Duration::from_millis(50)));
        assert!(status().remaining.is_some() && on());
        std::thread::sleep(Duration::from_millis(80));
        assert!(!status().remaining.is_some() && !on());
        // A stale timer of an older switch-on must not end a newer one.
        let first = enable(Level::Debug, None);
        let second = enable(Level::Trace, None);
        assert!(!disable_if_generation(first) && on());
        assert!(disable_if_generation(second) && !on());
        set_sink(None);
    }

    #[test]
    fn fields_are_redacted_and_the_context_is_attached() {
        let _g = serial();
        let capture = Capture::default();
        set_sink(Some(Box::new(capture.clone())));
        enable(Level::Debug, None);
        let ctx = new_ctx();
        let rid = ctx.rid().to_owned();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(scope(ctx.clone(), async {
            set_cluster("m.AbCdEfGhIjKlMnOpQrStUvWxYz012345");
            set_user("alice");
            note("rows", 3u64);
            emit(Level::Debug, "t", "e", |f| {
                f.str(
                    "msg",
                    "failed with password=hunter2 and Authorization: Basic QUJDREVGR0g=",
                )
                .value("detail", serde_json::json!({"token": "abc", "ok": 1}));
            });
            emit(Level::Debug, "t", "end", |f| ctx.finish_fields(f));
        }));
        disable();
        set_sink(None);
        let text = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        for secret in ["hunter2", "QUJDREVGR0g", "AbCdEfGhIjKl", "\"abc\""] {
            assert!(!text.contains(secret), "{secret} leaked: {text}");
        }
        assert!(text.contains(&rid) && text.contains("\"user\":\"alice\""));
        assert!(text.contains("manual-") && text.contains("\"rows\":3"));
    }

    #[test]
    fn the_switch_values_parse() {
        assert_eq!(Level::parse_switch("1"), Ok(Level::Debug));
        assert_eq!(Level::parse_switch("TRACE"), Ok(Level::Trace));
        assert_eq!(Level::parse_switch("off"), Ok(Level::Off));
        assert!(Level::parse_switch("loud").is_err());
        assert_eq!(Level::parse_configured("trace"), Some(Level::Trace));
        assert_eq!(Level::parse_configured("off"), None);
    }
}
