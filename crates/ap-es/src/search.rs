//! The free-text filter of the tables: one lowercase search string per row, and a matcher that
//! tests a term against it.
//!
//! The search string of a row is made from the row the table sends to the browser (the API row
//! type), so every column the table shows is in it, and a column added to the row later is searched
//! without touching this module. Each value is written as the column shows it: names, addresses,
//! versions, attributes, and health words as they are; numbers as plain digits; byte sizes, dates,
//! and durations additionally in the form the screen displays (`1.5 GB`, `2026-03-01 12:30`,
//! `3d 4h`); a flag that is set as the name of its column. Values are separated by a newline, so a
//! word never matches across two values and a `*` pattern is tested against each value whole.
//!
//! The search strings are built once per snapshot (or per table build) on the blocking pool, in
//! parallel, and a filter request is a scan over them. Values that are not part of the snapshot
//! (rates, network traffic, disk-full estimates) are written the same way for the nodes that have
//! one, per request, and only tried for a row whose snapshot text did not already match.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

use crate::query::NameMatcher;
use crate::tables::StrArena;

/// Separator between the values of one row.
pub const SEP: char = '\n';

/// How a number is shown besides its digits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Plain,
    Bytes,
    /// Epoch milliseconds shown as a UTC date and time.
    Date,
    /// Milliseconds shown as `3d 4h`.
    DurationMs,
    /// Seconds shown as `3d 4h`.
    DurationS,
}

fn shown_of(key: &str) -> Shown {
    match key {
        "created" | "start_time" | "end_time" | "start_time_ms" | "end_time_ms"
        | "last_write_ms" | "last_write" | "modified" | "modified_ms" | "updated" | "date"
        | "lifecycle_ms" | "phase_time_ms" => Shown::Date,
        "uptime_ms" | "age_ms" | "duration_ms" | "took_ms" | "running_ms" | "time_ms"
        | "delete_after_ms" => Shown::DurationMs,
        "eta_s" | "age_s" | "duration_s" | "running_s" | "uptime_s" => Shown::DurationS,
        k if k.ends_with("_bytes") || k == "bytes" => Shown::Bytes,
        k if k.ends_with("_ms") && k.contains("time") => Shown::Date,
        _ => Shown::Plain,
    }
}

const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];

/// A byte size as the screens show it (`web/src/lib/format.ts` `formatBytes`).
pub fn format_bytes(bytes: f64) -> String {
    if !bytes.is_finite() {
        return String::new();
    }
    if bytes < 1024.0 {
        return format!("{} B", bytes.round());
    }
    let (mut value, mut unit) = (bytes, 0);
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    format!("{value:.digits$} {}", UNITS[unit])
}

/// A duration in the two largest units (`3d 4h`, `5h 12m`, `12m`, `40s`).
pub fn format_duration(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return String::new();
    }
    let s = (ms / 1000.0).floor() as u64;
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

/// `2026-03-01 12:30` and `2026-03-01` of an instant (UTC).
fn format_date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (y, mo, d) = crate::datedstreams::civil_from_days(days);
    let minutes = ms.rem_euclid(86_400_000) / 60_000;
    format!(
        "{y:04}-{mo:02}-{d:02} {:02}:{:02}\n{y:04}-{mo:02}-{d:02}",
        minutes / 60,
        minutes % 60
    )
}

fn push(out: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push(SEP);
    }
    out.push_str(text);
}

fn push_number(out: &mut String, key: &str, v: &Value) {
    let Some(n) = v.as_f64() else { return };
    if let Some(i) = v.as_i64() {
        push(out, &i.to_string());
    } else if let Some(u) = v.as_u64() {
        push(out, &u.to_string());
    } else if n.is_finite() {
        // A figure with decimals as it is, and rounded: `12.345` is found by `12.3` and by `12`.
        let two = format!("{n:.2}");
        push(out, two.trim_end_matches('0').trim_end_matches('.'));
        push(out, &format!("{:.0}", n.round()));
    }
    match shown_of(key) {
        Shown::Plain => {}
        Shown::Bytes => push(out, &format_bytes(n)),
        Shown::Date => push(out, &format_date(n as i64)),
        Shown::DurationMs => push(out, &format_duration(n)),
        Shown::DurationS => push(out, &format_duration(n * 1000.0)),
    }
}

/// The words a flag column shows besides the name of the column.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Flags {
    /// Only the name of the column for a set flag (and `true` / `false`).
    Plain,
    /// `yes` for a set flag (the column shows `yes` or a dash).
    Yes,
    /// `yes` and `no`.
    YesNo,
}

fn walk(out: &mut String, key: &str, v: &Value, flags: Flags) {
    match v {
        Value::Null => {}
        Value::Bool(true) => {
            push(out, key);
            push(out, "true");
            if flags != Flags::Plain {
                push(out, "yes");
            }
        }
        Value::Bool(false) => {
            push(out, "false");
            if flags == Flags::YesNo {
                push(out, "no");
            }
        }
        Value::Number(_) => push_number(out, key, v),
        Value::String(s) => {
            push(out, s);
            // `replica_recovery` is also written `replica recovery`, the way the screens say it.
            if s.contains('_') && !s.contains(char::is_whitespace) {
                push(out, &s.replace('_', " "));
            }
        }
        Value::Array(items) => items.iter().for_each(|item| walk(out, key, item, flags)),
        Value::Object(map) => map.iter().for_each(|(k, item)| walk(out, k, item, flags)),
    }
}

/// The values of `row` as they are shown, separated by [`SEP`] (not lowercased).
pub fn row_values<T: Serialize>(row: &T) -> String {
    row_values_as(row, Flags::Plain)
}

/// [`row_values`] for a table whose flag columns show the words of `flags`.
pub fn row_values_as<T: Serialize>(row: &T, flags: Flags) -> String {
    let mut out = String::new();
    if let Ok(v) = serde_json::to_value(row) {
        walk(&mut out, "", &v, flags);
    }
    out
}

/// [`row_values`], lowercase.
pub fn values_lower<T: Serialize>(row: &T) -> String {
    row_values(row).to_lowercase()
}

/// The search strings of a table, lowercase, one per row.
#[derive(Debug, Default)]
pub struct RowText(StrArena);

impl RowText {
    /// Builds the strings of `len` rows; `text(i)` is the (not lowercased) text of row `i`. Runs on
    /// as many threads as the machine has cores (call it from the blocking pool).
    pub fn build(len: usize, text: impl Fn(usize) -> String + Sync) -> Self {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        if len < 2048 || threads < 2 {
            return Self(Self::chunk(0..len, &text));
        }
        let step = len.div_ceil(threads);
        let parts: Vec<StrArena> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    let range = (t * step).min(len)..((t + 1) * step).min(len);
                    let text = &text;
                    scope.spawn(move || Self::chunk(range, text))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });
        let mut all = StrArena::default();
        for part in &parts {
            all.extend_from(part);
        }
        Self(all)
    }

    fn chunk(range: std::ops::Range<usize>, text: &(impl Fn(usize) -> String + Sync)) -> StrArena {
        let mut arena = StrArena::default();
        arena.reserve(range.len(), range.len() * 96);
        for i in range {
            arena.push_lower(&text(i));
        }
        arena
    }

    /// The text of row `i` (empty when out of range).
    pub fn get(&self, i: usize) -> &str {
        self.0.get(i)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn heap_bytes(&self) -> usize {
        self.0.heap_bytes()
    }
}

/// The search strings of a table, built on first use and kept with the table.
#[derive(Debug, Default)]
pub struct SearchIndex(std::sync::OnceLock<RowText>);

impl SearchIndex {
    /// The strings of `rows`, as shown (see [`row_values_as`]).
    pub fn of<T: Serialize + Sync>(&self, rows: &[T], flags: Flags) -> &RowText {
        self.build(rows.len(), |i| row_values_as(&rows[i], flags))
    }

    /// The strings of `len` rows with a text of your own for each.
    pub fn build(&self, len: usize, text: impl Fn(usize) -> String + Sync) -> &RowText {
        self.0.get_or_init(|| RowText::build(len, text))
    }

    pub fn heap_bytes(&self) -> usize {
        self.0.get().map_or(0, RowText::heap_bytes)
    }
}

/// Texts of values that come with the request, by row name (lowercase, values separated by
/// [`SEP`]).
pub type ExtraText = HashMap<String, String>;

/// Adds the values of `row` to the extra text of the row named `name`.
pub fn add_extra<T: Serialize>(extra: &mut ExtraText, name: &str, row: &T) {
    let values = values_lower(row);
    if values.is_empty() {
        return;
    }
    let slot = extra.entry(name.to_owned()).or_default();
    push(slot, &values);
}

/// A validated free-text term: whitespace separated words, all of which have to match. A word is a
/// case-insensitive substring of the row text, or a `*` pattern that has to match one value
/// whole (`logs-*`, `10.0.*`).
#[derive(Debug, Clone)]
pub struct Terms {
    words: Vec<NameMatcher>,
}

impl Terms {
    /// No term (an empty or blank one) matches every row.
    pub fn new(q: Option<&str>) -> Self {
        Self {
            words: q
                .unwrap_or("")
                .split_whitespace()
                .map(|w| NameMatcher::new(Some(w)))
                .filter(|m| !m.is_any())
                .collect(),
        }
    }

    pub fn is_any(&self) -> bool {
        self.words.is_empty()
    }

    fn word_in(m: &NameMatcher, text: &str) -> bool {
        match m {
            NameMatcher::Glob(_) => text.split(SEP).any(|v| m.matches(v)),
            _ => m.matches(text),
        }
    }

    /// True when every word matches `text` (already lowercase).
    pub fn matches(&self, text: &str) -> bool {
        self.words.iter().all(|m| Self::word_in(m, text))
    }

    /// Like [`Terms::matches`], and a word that `text` does not contain may be found in `extra`
    /// (called at most once, only when needed).
    pub fn matches_with(&self, text: &str, extra: impl FnOnce() -> Option<String>) -> bool {
        let mut extra = Some(extra);
        let mut cached: Option<String> = None;
        self.words.iter().all(|m| {
            if Self::word_in(m, text) {
                return true;
            }
            if let Some(f) = extra.take() {
                cached = f();
            }
            cached.as_deref().is_some_and(|e| Self::word_in(m, e))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct Row {
        name: String,
        count: u32,
        master: bool,
        used_bytes: Option<u64>,
        created: Option<i64>,
        uptime_ms: Option<u64>,
        load: Option<f64>,
        gone: Option<String>,
        tags: Vec<String>,
    }

    fn row() -> Row {
        Row {
            name: "Node-A".into(),
            count: 42,
            master: true,
            used_bytes: Some(1_610_612_736),
            created: Some(1_772_368_200_000),
            uptime_ms: Some(3 * 86_400_000 + 4 * 3_600_000),
            load: Some(1.5),
            gone: None,
            tags: vec!["hot".into(), "10.1.2.3".into()],
        }
    }

    #[test]
    fn values_are_written_as_shown() {
        let t = row_values(&row()).to_lowercase();
        for want in [
            "node-a",
            "42",
            "master",
            "1610612736",
            "1.50 gb",
            "2026-03-01 12:30",
            "2026-03-01",
            "3d 4h",
            "1.5",
            "10.1.2.3",
            "hot",
        ] {
            assert!(t.contains(want), "{want:?} missing from {t:?}");
        }
    }

    #[test]
    fn terms_are_anded_in_any_order_case_insensitive() {
        let text = row_values(&row()).to_lowercase();
        assert!(Terms::new(Some("NODE 42")).matches(&text));
        assert!(Terms::new(Some("42 node-a hot")).matches(&text));
        assert!(!Terms::new(Some("node 43")).matches(&text));
        assert!(Terms::new(None).matches(&text));
        assert!(Terms::new(Some("   ")).is_any());
    }

    #[test]
    fn a_pattern_matches_one_value_whole() {
        let text = row_values(&row()).to_lowercase();
        assert!(Terms::new(Some("node-*")).matches(&text));
        assert!(Terms::new(Some("10.1.*")).matches(&text));
        assert!(!Terms::new(Some("ode-*")).matches(&text));
        assert!(!Terms::new(Some("node-*x")).matches(&text));
    }

    #[test]
    fn a_word_does_not_match_across_two_values() {
        // "a" ends one value and "42" starts the next one.
        assert!(!Terms::new(Some("a42")).matches("node-a\n42"));
    }

    #[test]
    fn extra_text_is_tried_only_for_what_the_row_lacks() {
        let t = Terms::new(Some("alpha 7.5"));
        let mut called = 0;
        assert!(t.matches_with("alpha", || {
            called += 1;
            Some("7.5".into())
        }));
        assert_eq!(called, 1);
        let mut called = 0;
        assert!(Terms::new(Some("alpha")).matches_with("alpha", || {
            called += 1;
            None
        }));
        assert_eq!(called, 0);
        assert!(!t.matches_with("alpha", || None));
    }

    #[test]
    fn rows_are_built_in_order_across_threads() {
        let built = RowText::build(10_000, |i| format!("Row{i}\n{}", i * 2));
        assert_eq!(built.len(), 10_000);
        assert_eq!(built.get(0), "row0\n0");
        assert_eq!(built.get(9_999), "row9999\n19998");
        assert_eq!(built.get(4_321), "row4321\n8642");
    }

    #[test]
    fn bytes_and_durations_follow_the_screen() {
        assert_eq!(format_bytes(512.0), "512 B");
        assert_eq!(format_bytes(1536.0), "1.50 KB");
        assert_eq!(format_bytes(150.0 * 1024.0 * 1024.0), "150 MB");
        assert_eq!(format_duration(40_000.0), "40s");
        assert_eq!(format_duration(125.0 * 60_000.0), "2h 5m");
    }
}
