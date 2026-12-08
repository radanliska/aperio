//! Groups of data streams whose names differ only by a time token (`logs-app-2026.12.01`,
//! `logs-app-2026.12.02`, ...): a client or a template that creates a new data stream per period.
//! Every stream adds backing indices, shards, mappings, and ILM state, so such a group grows the
//! cluster state without limit. This is the pure part of the `datastream_dated_names` health check
//! (the check itself is in [`crate::healthcheck`]).
//!
//! Three layers:
//!
//! 1. [`date_token_base`] recognizes a trailing time token in a name and returns the rest of the
//!    name (the base) and the format of the token.
//! 2. [`analyze`] groups the streams by (base, token kind) and works out, per group, the exact
//!    numbers of what exists now (members, shards, sizes), the creation times of the members, the
//!    new streams per day, and a forecast.
//! 3. The forecast is always labeled as one and depends on what deletes the data. ILM deletes a
//!    whole stream after `min_age`, so there is a steady state: new streams per day x retention
//!    days x median footprint of the members created in the last 7 days (old members may already
//!    be shrunk or merged). The data stream lifecycle never deletes the write index or the stream,
//!    so the number of streams grows without limit: 30 days of new streams x the median write
//!    index, plus the rest of the data inside the retention window. Without a retention, or with a mixed or
//!    unknown one, the growth per 30 days (of the stream count only, when mixed or unknown). It is only
//!    computed from at least [`MIN_MEMBERS`] members created on at least [`MIN_DAYS`] distinct days.

use std::collections::HashMap;

pub const DAY_MS: i64 = 86_400_000;
/// A forecast needs at least this many members ...
pub const MIN_MEMBERS: usize = 3;
/// ... created on at least this many distinct (UTC) days.
pub const MIN_DAYS: usize = 2;

const SEPARATORS: &[u8; 3] = b"-._";
/// 2000-01-01T00:00:00Z and 2099-12-31T23:59:59Z in epoch seconds: the range of a plausible epoch.
const EPOCH_MIN_S: i64 = 946_684_800;
const EPOCH_MAX_S: i64 = 4_102_444_799;

// ---------------------------------------------------------------- the normalizer

/// The format of a time token, with the separator it uses where that matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// `yyyy.MM.dd`, `yyyy-MM-dd`, `yyyy_MM_dd`.
    Day(char),
    /// A day and an hour: `yyyy.MM.dd.HH` (the hour may follow any separator).
    DayHour(char),
    /// `yyyy.MM` or `yyyy-MM` (a number up to 53 after the year: a month, or a week of a stream
    /// that names its weeks `yyyy.ww`).
    Period(char),
    /// `yyyy-wWW`, `yyyy.WW` with a `w`.
    Week(char),
    /// `yyyyMMdd`.
    Compact8,
    /// `yyyyMMddHH`.
    Compact10,
    /// Ten digits: seconds since the epoch.
    EpochSeconds,
    /// Thirteen digits: milliseconds since the epoch.
    EpochMillis,
}

impl TokenKind {
    /// The format as the user knows it (`yyyy.MM.dd`).
    pub fn label(self) -> String {
        match self {
            Self::Day(s) => format!("yyyy{s}MM{s}dd"),
            Self::DayHour(s) => format!("yyyy{s}MM{s}dd{s}HH"),
            Self::Period(s) => format!("yyyy{s}MM"),
            Self::Week(s) => format!("yyyy{s}wWW"),
            Self::Compact8 => "yyyyMMdd".to_owned(),
            Self::Compact10 => "yyyyMMddHH".to_owned(),
            Self::EpochSeconds => "epoch seconds".to_owned(),
            Self::EpochMillis => "epoch milliseconds".to_owned(),
        }
    }
}

/// A recognized token: the name before it (with the separator that precedes it), its format, and
/// the instant it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub base: String,
    pub kind: TokenKind,
    pub time_ms: i64,
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `2026-12-01` of an instant (UTC).
pub fn fmt_date(ms: i64) -> String {
    let (y, m, d) = civil_from_days(ms.div_euclid(DAY_MS));
    format!("{y:04}-{m:02}-{d:02}")
}

/// The value of `b` when it is two or four ASCII digits (any other length is not a number here).
fn num(b: &[u8]) -> Option<i64> {
    if b.is_empty() || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    b.iter()
        .try_fold(0i64, |a, d| Some(a * 10 + i64::from(d - b'0')))
}

fn year(b: &[u8]) -> Option<i64> {
    num(b).filter(|y| (2000..=2099).contains(y))
}

fn in_range(v: Option<i64>, lo: i64, hi: i64) -> Option<i64> {
    v.filter(|n| (lo..=hi).contains(n))
}

fn is_sep(c: u8) -> bool {
    SEPARATORS.contains(&c)
}

/// A date with a validated month and day.
fn day_ms(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) * DAY_MS
}

/// The token at the very end of `name`: its start, format, and instant.
fn suffix_token(name: &str) -> Option<(usize, TokenKind, i64)> {
    let b = name.as_bytes();
    let n = b.len();
    // yyyy?MM?dd?HH, the hour after any separator.
    if n >= 13 {
        let t = &b[n - 13..];
        if is_sep(t[4]) && t[4] == t[7] && is_sep(t[10]) {
            let parsed = (|| {
                let (y, m) = (year(&t[..4])?, in_range(num(&t[5..7]), 1, 12)?);
                let d = in_range(num(&t[8..10]), 1, 31)?;
                let h = in_range(num(&t[11..13]), 0, 23)?;
                Some(day_ms(y, m, d) + h * 3_600_000)
            })();
            if let Some(ms) = parsed {
                return Some((n - 13, TokenKind::DayHour(t[4] as char), ms));
            }
        }
    }
    // yyyy?MM?dd
    if n >= 10 {
        let t = &b[n - 10..];
        if is_sep(t[4]) && t[4] == t[7] {
            let parsed = (|| {
                let (y, m) = (year(&t[..4])?, in_range(num(&t[5..7]), 1, 12)?);
                let d = in_range(num(&t[8..10]), 1, 31)?;
                Some(day_ms(y, m, d))
            })();
            if let Some(ms) = parsed {
                return Some((n - 10, TokenKind::Day(t[4] as char), ms));
            }
        }
    }
    // yyyy?wWW
    if n >= 8 {
        let t = &b[n - 8..];
        if is_sep(t[4]) && (t[5] == b'w' || t[5] == b'W') {
            let parsed = (|| {
                let y = year(&t[..4])?;
                let w = in_range(num(&t[6..8]), 1, 53)?;
                Some(day_ms(y, 1, 1) + (w - 1) * 7 * DAY_MS)
            })();
            if let Some(ms) = parsed {
                return Some((n - 8, TokenKind::Week(t[4] as char), ms));
            }
        }
    }
    // yyyy?MM (a number up to 53: a month, or a week)
    if n >= 7 {
        let t = &b[n - 7..];
        if is_sep(t[4]) {
            let parsed = (|| {
                let y = year(&t[..4])?;
                let p = in_range(num(&t[5..7]), 1, 53)?;
                Some(if p <= 12 {
                    day_ms(y, p, 1)
                } else {
                    day_ms(y, 1, 1) + (p - 1) * 7 * DAY_MS
                })
            })();
            if let Some(ms) = parsed {
                return Some((n - 7, TokenKind::Period(t[4] as char), ms));
            }
        }
    }
    // A maximal run of digits: yyyyMMdd, yyyyMMddHH, or an epoch.
    let run = b.iter().rev().take_while(|c| c.is_ascii_digit()).count();
    let t = &b[n - run..];
    match run {
        8 => {
            let (y, m) = (year(&t[..4])?, in_range(num(&t[4..6]), 1, 12)?);
            let d = in_range(num(&t[6..8]), 1, 31)?;
            Some((n - 8, TokenKind::Compact8, day_ms(y, m, d)))
        }
        10 => {
            let hour = (|| {
                let (y, m) = (year(&t[..4])?, in_range(num(&t[4..6]), 1, 12)?);
                let d = in_range(num(&t[6..8]), 1, 31)?;
                let h = in_range(num(&t[8..10]), 0, 23)?;
                Some(day_ms(y, m, d) + h * 3_600_000)
            })();
            if let Some(ms) = hour {
                return Some((n - 10, TokenKind::Compact10, ms));
            }
            let s = in_range(num(t), EPOCH_MIN_S, EPOCH_MAX_S)?;
            Some((n - 10, TokenKind::EpochSeconds, s * 1000))
        }
        13 => {
            let ms = in_range(num(t), EPOCH_MIN_S * 1000, EPOCH_MAX_S * 1000 + 999)?;
            Some((n - 13, TokenKind::EpochMillis, ms))
        }
        _ => None,
    }
}

/// Recognizes a time token at the end of a data stream name. Only the trailing token counts, it
/// must follow a separator (`-`, `.`, or `_`) after a non-empty base, and every part must be
/// plausible: year 2000-2099, month 01-12, day 01-31, hour 00-23, week 01-53, an epoch between
/// the years 2000 and 2099. `logs-2026-prod`, `app-v2026`, and `metrics-2026` are not dated names.
pub fn parse_token(name: &str) -> Option<Token> {
    let (start, kind, time_ms) = suffix_token(name)?;
    let b = name.as_bytes();
    if start == 0 || !is_sep(b[start - 1]) {
        return None;
    }
    let base = &name[..start];
    if !base.bytes().any(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(Token {
        base: base.to_owned(),
        kind,
        time_ms,
    })
}

/// The name without its trailing time token (the separator before the token stays: `logs-app-`)
/// and the format of the token; `None` when the name does not end in one.
pub fn date_token_base(name: &str) -> Option<(String, TokenKind)> {
    parse_token(name).map(|t| (t.base, t.kind))
}

// ---------------------------------------------------------------- the analysis

/// How a stream is retained, as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Retention {
    /// Deleted after this many milliseconds, by ILM (the whole stream goes) or by the data stream
    /// lifecycle (old backing indices go, the write index and the stream stay).
    After(i64, Source),
    /// Nothing deletes the data.
    Forever,
    /// Not known (the ILM policies could not be read, or the policy is not among them).
    Unknown,
    /// Only for a group: its members are retained in different ways.
    Mixed,
}

/// What enforces a retention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The `delete` phase of an ILM policy (`min_age`).
    Ilm,
    /// `data_retention` of the data stream lifecycle.
    Lifecycle,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ilm => "ILM delete min_age",
            Self::Lifecycle => "data stream lifecycle",
        }
    }
}

/// One data stream of a dated group, with the exact figures of its backing indices.
#[derive(Debug, Clone)]
pub struct Member {
    pub name: String,
    /// Creation date of the oldest backing index, from the snapshot.
    pub first_backing_created: Option<i64>,
    /// Generation number of that backing index (`-000001`), when its name has one.
    pub first_backing_generation: Option<u64>,
    /// Primary and replica shard copies of all backing indices.
    pub shards: u64,
    pub primary_shards: u64,
    pub store: u64,
    pub primary_store: u64,
    /// Shard copies and size of the newest backing index (the write index).
    pub write_shards: u64,
    pub write_store: u64,
    /// Backing indices that are not in the snapshot (their figures are missing from the sums).
    pub missing_backing: u32,
    pub retention: Retention,
}

/// The creation time of a stream and where it comes from. The creation date of the first backing
/// index is the best source; it stands for the stream only while that index is generation 1 (an
/// older one may have been deleted); otherwise, and without a creation date, the time named by
/// the token in the stream name is used.
fn created_of(m: &Member, token_ms: i64) -> (i64, bool) {
    match (m.first_backing_created, m.first_backing_generation) {
        (Some(c), None | Some(0..=1)) => (c, false),
        _ => (token_ms, true),
    }
}

/// The result of the forecast; never a measurement.
#[derive(Debug, Clone, PartialEq)]
pub enum Forecast {
    /// Fewer than [`MIN_MEMBERS`] members or fewer than [`MIN_DAYS`] distinct creation days.
    NotEnoughHistory,
    /// No stream was created in the last 7 days.
    NoNewStreams,
    /// ILM deletes whole streams after `min_age` (also a stream that stopped receiving data), so
    /// the number settles: streams, shards, and bytes at steady state.
    SteadyState {
        streams: f64,
        shards: f64,
        store: f64,
        retention_days: f64,
    },
    /// The data stream lifecycle deletes old backing indices but never the write index and never
    /// the stream: the number of streams grows without limit. Over 30 days: the write indices of
    /// the new streams (they stay) plus the rest of the data inside the retention window (it
    /// leaves again); the two parts do not overlap.
    GrowsWithoutLimit {
        streams: f64,
        write_shards: f64,
        write_store: f64,
        window_shards: f64,
        window_store: f64,
        retention_days: f64,
    },
    /// Nothing deletes the streams: what 30 more days add.
    Growth30 {
        streams: f64,
        shards: f64,
        store: f64,
    },
    /// The retention is mixed or unknown: only the growth of the number of streams in 30 days.
    StreamsOnly { streams: f64, reason: &'static str },
}

/// Everything known about one group.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// The base with the placeholder: `logs-app-<date>`.
    pub display: String,
    /// The base without the placeholder, as it is typed in a filter: `logs-app-`.
    pub base: String,
    pub kind: TokenKind,
    pub members: usize,
    pub shards: u64,
    pub primary_shards: u64,
    pub store: u64,
    pub primary_store: u64,
    pub missing_backing: u32,
    pub first: String,
    pub last: String,
    pub first_created: i64,
    pub last_created: i64,
    pub created_from_name: usize,
    /// Members created in the last 7 and 30 days.
    pub last7: usize,
    pub last30: usize,
    /// The days the 7 and 30 day counts cover: the window itself, or the history there is when it
    /// is shorter (at least one day).
    pub window7: f64,
    pub window30: f64,
    pub per_day7: f64,
    pub per_day30: f64,
    pub recent: usize,
    pub median_shards: f64,
    pub median_store: f64,
    /// Median shard copies and size of the write index of the recent members.
    pub median_write_shards: f64,
    pub median_write_store: f64,
    pub retention: Retention,
    pub distinct_days: usize,
    pub forecast: Forecast,
}

/// A member with its creation time and whether that time comes from the name.
type Placed<'a> = (&'a Member, i64, bool);

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 {
        v[m]
    } else {
        (v[m - 1] + v[m]) / 2.0
    }
}

/// The retention of a group: when its members are retained in different ways (ILM, lifecycle,
/// none, unknown) it is `Mixed`; otherwise the most common one, the longest on a tie.
fn group_retention(members: &[&Member]) -> Retention {
    let class = |r: &Retention| match r {
        Retention::After(_, Source::Ilm) => 0,
        Retention::After(_, Source::Lifecycle) => 1,
        Retention::Forever => 2,
        Retention::Unknown => 3,
        Retention::Mixed => 4,
    };
    let Some(first) = members.first() else {
        return Retention::Forever;
    };
    if members
        .iter()
        .any(|m| class(&m.retention) != class(&first.retention))
    {
        return Retention::Mixed;
    }
    let mut counts: HashMap<Retention, usize> = HashMap::new();
    for m in members {
        *counts.entry(m.retention).or_default() += 1;
    }
    let length = |r: &Retention| match r {
        Retention::After(ms, _) => *ms,
        _ => 0,
    };
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| length(&a.0).cmp(&length(&b.0))))
        .map_or(Retention::Forever, |(r, _)| r)
}

fn build_group(base: &str, kind: TokenKind, members: &[Placed], now: i64) -> Group {
    // Oldest first; the name breaks ties so the result does not depend on the input order.
    let mut sorted: Vec<&Placed> = members.iter().collect();
    sorted.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.name.cmp(&b.0.name)));
    let first = sorted[0];
    let last = sorted[sorted.len() - 1];
    let sum = |f: fn(&Member) -> u64| members.iter().map(|m| f(m.0)).sum::<u64>();
    let cutoff7 = now - 7 * DAY_MS;
    let cutoff30 = now - 30 * DAY_MS;
    let last7 = members.iter().filter(|m| m.1 >= cutoff7).count();
    let last30 = members.iter().filter(|m| m.1 >= cutoff30).count();
    let history_days = ((now - first.1) as f64 / DAY_MS as f64).max(1.0);
    let window7 = history_days.min(7.0);
    let window30 = history_days.min(30.0);
    let per_day7 = last7 as f64 / window7;
    let per_day30 = last30 as f64 / window30;
    let days: std::collections::HashSet<i64> =
        members.iter().map(|m| m.1.div_euclid(DAY_MS)).collect();
    let recent: Vec<&Member> = members
        .iter()
        .filter(|m| m.1 >= cutoff7)
        .map(|m| m.0)
        .collect();
    let median_shards = median(recent.iter().map(|m| m.shards as f64).collect());
    let median_store = median(recent.iter().map(|m| m.store as f64).collect());
    let median_write_shards = median(recent.iter().map(|m| m.write_shards as f64).collect());
    let median_write_store = median(recent.iter().map(|m| m.write_store as f64).collect());
    let all: Vec<&Member> = members.iter().map(|m| m.0).collect();
    let retention = group_retention(&all);
    let forecast = if members.len() < MIN_MEMBERS || days.len() < MIN_DAYS {
        Forecast::NotEnoughHistory
    } else if last7 == 0 {
        Forecast::NoNewStreams
    } else {
        let streams30 = per_day7 * 30.0;
        match retention {
            Retention::Unknown | Retention::Mixed => Forecast::StreamsOnly {
                streams: streams30,
                reason: if retention == Retention::Mixed {
                    "mixed"
                } else {
                    "unknown"
                },
            },
            Retention::After(ms, Source::Ilm) => {
                let retention_days = ms as f64 / DAY_MS as f64;
                let streams = per_day7 * retention_days;
                Forecast::SteadyState {
                    streams,
                    shards: streams * median_shards,
                    store: streams * median_store,
                    retention_days,
                }
            }
            Retention::After(ms, Source::Lifecycle) => {
                let retention_days = ms as f64 / DAY_MS as f64;
                let in_window = per_day7 * retention_days;
                Forecast::GrowsWithoutLimit {
                    streams: streams30,
                    write_shards: streams30 * median_write_shards,
                    write_store: streams30 * median_write_store,
                    // What leaves again is the footprint without the write index, which stays.
                    window_shards: in_window * (median_shards - median_write_shards).max(0.0),
                    window_store: in_window * (median_store - median_write_store).max(0.0),
                    retention_days,
                }
            }
            Retention::Forever => Forecast::Growth30 {
                streams: streams30,
                shards: streams30 * median_shards,
                store: streams30 * median_store,
            },
        }
    };
    Group {
        display: format!("{base}<date>"),
        base: base.to_owned(),
        kind,
        members: members.len(),
        shards: sum(|m| m.shards),
        primary_shards: sum(|m| m.primary_shards),
        store: sum(|m| m.store),
        primary_store: sum(|m| m.primary_store),
        missing_backing: members.iter().map(|m| m.0.missing_backing).sum(),
        first: first.0.name.clone(),
        last: last.0.name.clone(),
        first_created: first.1,
        last_created: last.1,
        created_from_name: members.iter().filter(|m| m.2).count(),
        last7,
        last30,
        window7,
        window30,
        per_day7,
        per_day30,
        recent: recent.len(),
        median_shards,
        median_store,
        median_write_shards,
        median_write_store,
        retention,
        distinct_days: days.len(),
        forecast,
    }
}

impl Group {
    /// Still growing: a member was created in the last 7 days.
    pub fn is_active(&self) -> bool {
        self.last7 > 0
    }

    /// No member was created in the last 30 days.
    pub fn is_resolved(&self) -> bool {
        self.last30 == 0
    }
}

/// The default order: groups that are still growing first (the most new members per day first),
/// then the larger group, then the one with more shards, then by name.
pub fn default_order(a: &Group, b: &Group) -> std::cmp::Ordering {
    b.is_active()
        .cmp(&a.is_active())
        .then_with(|| b.per_day7.total_cmp(&a.per_day7))
        .then(b.members.cmp(&a.members))
        .then(b.shards.cmp(&a.shards))
        .then_with(|| a.display.cmp(&b.display))
}

/// Whether `base` (`logs-legacy-`) starts with one of the ignored prefixes.
pub fn is_ignored(base: &str, prefixes: &[String]) -> bool {
    prefixes
        .iter()
        .any(|p| !p.trim().is_empty() && base.starts_with(p.trim()))
}

/// The columns the groups can be sorted by (the keys of the `sort` parameter).
pub const SORT_KEYS: &[&str] = &[
    "group", "members", "new", "shards", "size", "forecast", "first", "last",
];

/// Which groups a page lists.
#[derive(Debug, Clone, Copy, Default)]
pub struct Filter {
    pub only_active: bool,
    pub hide_resolved: bool,
}

impl Filter {
    pub fn keeps(&self, g: &Group) -> bool {
        (!self.only_active || g.is_active()) && (!self.hide_resolved || !g.is_resolved())
    }
}

/// The groups that pass `filter`, sorted by `sort` (a key of [`SORT_KEYS`]; `None` or an unknown
/// key keeps the default order), then the window `offset`/`limit`. Returns the window and how many
/// groups passed the filter. `forecast` renders the forecast text the column sorts by.
pub fn page<'a>(
    groups: &'a [Group],
    filter: Filter,
    sort: Option<(&str, bool)>,
    offset: usize,
    limit: usize,
    forecast: impl Fn(&Group) -> String,
) -> (Vec<&'a Group>, usize) {
    let mut kept: Vec<&Group> = groups.iter().filter(|g| filter.keeps(g)).collect();
    if let Some((key, desc)) = sort.filter(|(k, _)| SORT_KEYS.contains(k)) {
        kept.sort_by(|a, b| {
            let o = match key {
                "group" => a.display.cmp(&b.display),
                "members" => a.members.cmp(&b.members),
                "new" => a.per_day7.total_cmp(&b.per_day7),
                "shards" => a.shards.cmp(&b.shards),
                "size" => a.store.cmp(&b.store),
                "forecast" => forecast(a).cmp(&forecast(b)),
                "first" => a.first_created.cmp(&b.first_created),
                _ => a.last_created.cmp(&b.last_created),
            };
            (if desc { o.reverse() } else { o }).then_with(|| default_order(a, b))
        });
    }
    let matched = kept.len();
    let window = kept.into_iter().skip(offset).take(limit).collect();
    (window, matched)
}

/// Groups the streams by (base, token kind) and analyzes every group; groups that are still
/// growing first (see [`default_order`]). Streams without a time token are ignored.
pub fn analyze(streams: &[Member], now: i64) -> Vec<Group> {
    let mut groups: HashMap<(String, TokenKind), Vec<Placed>> = HashMap::new();
    for m in streams {
        let Some(t) = parse_token(&m.name) else {
            continue;
        };
        let (created, from_name) = created_of(m, t.time_ms);
        groups
            .entry((t.base, t.kind))
            .or_default()
            .push((m, created, from_name));
    }
    let mut out: Vec<Group> = groups
        .iter()
        .map(|((base, kind), members)| build_group(base, *kind, members, now))
        .collect();
    out.sort_by(default_order);
    out
}

/// The generation number of a backing index name: `.ds-logs-2026.12.01-000001` gives 1.
pub fn backing_generation(index: &str) -> Option<u64> {
    let (_, tail) = index.rsplit_once('-')?;
    if tail.len() == 6 && tail.bytes().all(|c| c.is_ascii_digit()) {
        tail.parse().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str) -> Option<(String, String)> {
        date_token_base(name).map(|(b, k)| (b, k.label()))
    }

    fn hit(name: &str, base: &str, label: &str) {
        assert_eq!(
            kind(name),
            Some((base.to_owned(), label.to_owned())),
            "{name}"
        );
    }

    #[test]
    fn every_token_format_is_recognized() {
        hit("logs-app-2026.12.01", "logs-app-", "yyyy.MM.dd");
        hit("logs-app-2026-12-01", "logs-app-", "yyyy-MM-dd");
        hit("logs-app_2026_12_01", "logs-app_", "yyyy_MM_dd");
        hit("logs-app-20261201", "logs-app-", "yyyyMMdd");
        hit("logs-app-2026.12", "logs-app-", "yyyy.MM");
        hit("logs-app-2026-12", "logs-app-", "yyyy-MM");
        hit("logs-app-2026-w05", "logs-app-", "yyyy-wWW");
        hit("logs-app-2026.W05", "logs-app-", "yyyy.wWW");
        hit("logs-app-2026-42", "logs-app-", "yyyy-MM");
        hit("logs-app-2026120114", "logs-app-", "yyyyMMddHH");
        hit("logs-app-2026.12.01.14", "logs-app-", "yyyy.MM.dd.HH");
        hit("logs-app-2026-12-01-14", "logs-app-", "yyyy-MM-dd-HH");
        hit("logs-app-2026.12.01-14", "logs-app-", "yyyy.MM.dd.HH");
        hit("logs-app-1764547200", "logs-app-", "epoch seconds");
        hit("logs-app-1764547200000", "logs-app-", "epoch milliseconds");
        hit("a.2026.12.01", "a.", "yyyy.MM.dd");
    }

    #[test]
    fn near_misses_do_not_match() {
        for name in [
            "logs-2026-prod",
            "app-v2026",
            "metrics-2026",
            "app-2026",
            "app2026-12-01",
            "app-12026-12-01",
            "2026.12.01",
            "-2026.12.01",
            "logs-2026.12.01-prod",
            "logs-1999.12.01",
            "logs-2100.12.01",
            "logs-2026.13.01",
            "logs-2026.00.01",
            "logs-2026.12.00",
            "logs-2026.12.32",
            "logs-2026.12.01.24",
            "logs-20261301",
            "logs-20261232",
            "logs-2026-w00",
            "logs-2026-w54",
            "logs-2026-00",
            "logs-2026-54",
            "logs-2026.12-01",
            "logs-123456789",
            "logs-12345678901",
            "logs-123456789012",
            "logs-1234567890123456",
            "logs-12345678",
            "logs-2026",
            "app-1.2.3",
            "kibana-8.15.2",
            "logs-app",
            "",
        ] {
            assert_eq!(date_token_base(name), None, "{name}");
        }
    }

    #[test]
    fn only_the_trailing_token_counts() {
        hit("svc-2026-1-2026.12.01", "svc-2026-1-", "yyyy.MM.dd");
        hit("svc-2026.12.01-2026.12.02", "svc-2026.12.01-", "yyyy.MM.dd");
        hit("app-1.2026.12", "app-1.", "yyyy.MM");
        hit("app-2025-20261201", "app-2025-", "yyyyMMdd");
        hit("v2-logs-2026-12-01-14", "v2-logs-", "yyyy-MM-dd-HH");
    }

    #[test]
    fn epochs_must_be_plausible() {
        assert!(date_token_base("a-0946684799").is_none());
        hit("a-0946684800", "a-", "epoch seconds");
        hit("a-4102444799", "a-", "epoch seconds");
        assert!(date_token_base("a-4102444800").is_none());
        assert!(date_token_base("a-946684799999").is_none());
        hit("a-4102444799999", "a-", "epoch milliseconds");
        assert!(date_token_base("a-4102444800999").is_none());
        // Ten digits that read as a date and an hour are a date.
        hit("a-2026120114", "a-", "yyyyMMddHH");
    }

    #[test]
    fn the_token_names_an_instant() {
        let t = parse_token("a-2026.12.01").unwrap();
        assert_eq!(fmt_date(t.time_ms), "2026-12-01");
        let t = parse_token("a-2026-12-01-14").unwrap();
        assert_eq!(t.time_ms % DAY_MS, 14 * 3_600_000);
        let t = parse_token("a-1764547200").unwrap();
        assert_eq!(t.time_ms, 1_764_547_200_000);
        assert_eq!(fmt_date(t.time_ms), "2025-12-01");
        let t = parse_token("a-2026.03").unwrap();
        assert_eq!(fmt_date(t.time_ms), "2026-03-01");
        let t = parse_token("a-2026-w02").unwrap();
        assert_eq!(fmt_date(t.time_ms), "2026-01-08");
    }

    #[test]
    fn generation_of_a_backing_index() {
        assert_eq!(backing_generation(".ds-a-2026.12.01-000001"), Some(1));
        assert_eq!(backing_generation(".ds-a-2026.12.01-000012"), Some(12));
        assert_eq!(backing_generation("a-2026.12.01"), None);
        assert_eq!(backing_generation("plain"), None);
    }

    // ---- grouping and the numbers

    const NOW: i64 = 1_800_000_000_000;

    fn member(name: &str, age_days: f64, shards: u64, store: u64, retention: Retention) -> Member {
        Member {
            name: name.to_owned(),
            first_backing_created: Some(NOW - (age_days * DAY_MS as f64) as i64),
            first_backing_generation: Some(1),
            shards,
            primary_shards: shards.div_ceil(2),
            store,
            primary_store: store / 2,
            write_shards: 1,
            write_store: 10,
            missing_backing: 0,
            retention,
        }
    }

    /// `n` daily streams, one per day going back from `newest_age` days.
    fn daily(base: &str, n: usize, newest_age: f64, retention: Retention) -> Vec<Member> {
        (0..n)
            .map(|i| {
                member(
                    &format!("{base}2026.11.{:02}", i + 1),
                    newest_age + i as f64,
                    2,
                    100,
                    retention,
                )
            })
            .collect()
    }

    #[test]
    fn groups_split_by_base_and_by_format() {
        let mut v = daily("a-", 3, 0.5, Retention::Forever);
        v.extend(daily("b-", 2, 0.5, Retention::Forever));
        v.push(member("a-20261101", 3.0, 2, 100, Retention::Forever));
        v.push(member("plain", 3.0, 2, 100, Retention::Forever));
        let mut g = analyze(&v, NOW);
        g.sort_by(|a, b| b.members.cmp(&a.members).then(a.display.cmp(&b.display)));
        assert_eq!(g.len(), 3);
        assert_eq!((g[0].display.as_str(), g[0].members), ("a-<date>", 3));
        assert_eq!((g[1].display.as_str(), g[1].members), ("b-<date>", 2));
        assert_eq!(g[2].kind, TokenKind::Compact8);
    }

    #[test]
    fn exact_sums_and_first_and_last_member() {
        let mut v = vec![
            member("a-2026.11.01", 30.0, 4, 1000, Retention::Forever),
            member("a-2026.11.02", 29.0, 2, 500, Retention::Forever),
            member("a-2026.11.03", 28.0, 6, 250, Retention::Forever),
        ];
        v[1].missing_backing = 1;
        let g = &analyze(&v, NOW)[0];
        assert_eq!((g.shards, g.primary_shards), (12, 6));
        assert_eq!((g.store, g.primary_store), (1750, 875));
        assert_eq!(g.missing_backing, 1);
        assert_eq!(
            (g.first.as_str(), g.last.as_str()),
            ("a-2026.11.01", "a-2026.11.03")
        );
        assert_eq!(g.first_created, NOW - 30 * DAY_MS);
    }

    #[test]
    fn creation_time_falls_back_to_the_name_when_the_first_backing_index_is_gone() {
        let mut m = member("a-2026.11.10", 1.0, 2, 100, Retention::Forever);
        m.first_backing_generation = Some(7);
        let (t, from_name) = created_of(&m, parse_token(&m.name).unwrap().time_ms);
        assert!(from_name);
        assert_eq!(fmt_date(t), "2026-11-10");
        m.first_backing_generation = Some(1);
        assert!(!created_of(&m, 0).1);
        m.first_backing_generation = None;
        assert!(!created_of(&m, 0).1);
        m.first_backing_created = None;
        assert!(created_of(&m, 5).1);
    }

    #[test]
    fn new_per_day_states_the_window_it_covers() {
        // Twelve streams, one per day, the oldest 11.5 days old: 7 in 7 days, 12 in 11.5 days.
        let v = daily("a-", 12, 0.5, Retention::Forever);
        let g = &analyze(&v, NOW)[0];
        assert_eq!(g.last7, 7);
        assert_eq!(g.last30, 12);
        assert_eq!(g.window7, 7.0);
        assert!((g.window30 - 11.5).abs() < 1e-9);
        assert!((g.per_day7 - 1.0).abs() < 1e-9);
        assert!((g.per_day30 - 12.0 / 11.5).abs() < 1e-9);
        // A young group: the window is the history, never below one day.
        let v = daily("b-", 3, 0.1, Retention::Forever);
        let g = &analyze(&v, NOW)[0];
        assert!((g.window7 - 2.1).abs() < 1e-9);
        let v = vec![
            member("c-2026.11.01", 0.2, 1, 1, Retention::Forever),
            member("c-2026.11.02", 0.1, 1, 1, Retention::Forever),
        ];
        assert_eq!(analyze(&v, NOW)[0].window7, 1.0);
    }

    #[test]
    fn forecast_with_an_ilm_retention_is_a_steady_state_of_recent_members() {
        // 30 daily streams of 2 shards and 100 bytes; the retention is 30 days.
        let v = daily("a-", 30, 0.5, Retention::After(30 * DAY_MS, Source::Ilm));
        let g = &analyze(&v, NOW)[0];
        match &g.forecast {
            Forecast::SteadyState {
                streams,
                shards,
                store,
                retention_days,
            } => {
                assert!((streams - 30.0).abs() < 1e-9);
                assert!((shards - 60.0).abs() < 1e-9);
                assert!((store - 3000.0).abs() < 1e-9);
                assert_eq!(*retention_days, 30.0);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(g.recent, 7);
    }

    #[test]
    fn recent_members_decide_the_footprint_not_the_old_ones() {
        let mut v = daily("a-", 20, 0.5, Retention::After(10 * DAY_MS, Source::Ilm));
        for (i, m) in v.iter_mut().enumerate() {
            // The newest 7 are big, the old ones were shrunk to a tenth.
            if i >= 7 {
                m.shards = 1;
                m.store = 10;
            } else {
                m.shards = 10;
                m.store = 1000;
            }
        }
        let g = &analyze(&v, NOW)[0];
        assert_eq!((g.median_shards, g.median_store), (10.0, 1000.0));
        let Forecast::SteadyState { shards, store, .. } = g.forecast else {
            panic!("{:?}", g.forecast)
        };
        assert!((shards - 100.0).abs() < 1e-9 && (store - 10_000.0).abs() < 1e-9);
    }

    #[test]
    fn without_a_retention_the_growth_per_30_days_is_given() {
        let v = daily("a-", 10, 0.5, Retention::Forever);
        let Forecast::Growth30 {
            streams,
            shards,
            store,
        } = analyze(&v, NOW)[0].forecast
        else {
            panic!()
        };
        assert!((streams - 30.0).abs() < 1e-9);
        assert!((shards - 60.0).abs() < 1e-9);
        assert!((store - 3000.0).abs() < 1e-9);
    }

    #[test]
    fn too_little_history_gives_no_forecast() {
        // Two members only.
        let v = daily("a-", 2, 0.5, Retention::Forever);
        assert_eq!(analyze(&v, NOW)[0].forecast, Forecast::NotEnoughHistory);
        // Six members created on one day.
        let v: Vec<Member> = (1..=6)
            .map(|i| {
                member(
                    &format!("b-2026.11.0{i}"),
                    0.3 + f64::from(i) * 0.001,
                    2,
                    100,
                    Retention::Forever,
                )
            })
            .collect();
        let g = &analyze(&v, NOW)[0];
        assert_eq!(g.distinct_days, 1);
        assert_eq!(g.forecast, Forecast::NotEnoughHistory);
        // Exactly three members on two days is enough.
        let v = vec![
            member("c-2026.11.01", 1.1, 2, 100, Retention::Forever),
            member("c-2026.11.02", 0.2, 2, 100, Retention::Forever),
            member("c-2026.11.03", 0.1, 2, 100, Retention::Forever),
        ];
        assert!(matches!(
            analyze(&v, NOW)[0].forecast,
            Forecast::Growth30 { .. }
        ));
    }

    #[test]
    fn a_group_that_stopped_growing_has_no_forecast_but_is_said_so() {
        let v = daily("a-", 10, 20.0, Retention::Forever);
        let g = &analyze(&v, NOW)[0];
        assert_eq!(g.last7, 0);
        assert_eq!(g.forecast, Forecast::NoNewStreams);
    }

    #[test]
    fn a_lifecycle_retention_grows_without_limit() {
        // 10 daily streams, lifecycle retention 30 days. Single-index streams: the write index is
        // the whole stream (2 shards, 100 bytes), so nothing leaves again.
        let mut v = daily(
            "a-",
            10,
            0.5,
            Retention::After(30 * DAY_MS, Source::Lifecycle),
        );
        for m in &mut v {
            m.write_shards = 2;
            m.write_store = 100;
        }
        let Forecast::GrowsWithoutLimit {
            streams,
            write_shards,
            write_store,
            window_shards,
            window_store,
            retention_days,
        } = analyze(&v, NOW)[0].forecast
        else {
            panic!()
        };
        assert!((streams - 30.0).abs() < 1e-9);
        assert!((write_shards - 60.0).abs() < 1e-9 && (write_store - 3000.0).abs() < 1e-9);
        assert_eq!((window_shards, window_store), (0.0, 0.0));
        assert_eq!(retention_days, 30.0);
    }

    #[test]
    fn with_several_backing_indices_part_two_is_the_data_that_leaves_again() {
        // Streams of 5 backing indices: 10 shards and 1000 bytes in all, the write index 2 shards
        // and 100 bytes. 1 stream/day, 30 days retention.
        let mut v = daily(
            "a-",
            10,
            0.5,
            Retention::After(30 * DAY_MS, Source::Lifecycle),
        );
        for m in &mut v {
            m.shards = 10;
            m.store = 1000;
            m.write_shards = 2;
            m.write_store = 100;
        }
        let Forecast::GrowsWithoutLimit {
            streams,
            write_shards,
            write_store,
            window_shards,
            window_store,
            ..
        } = analyze(&v, NOW)[0].forecast
        else {
            panic!()
        };
        // Part 1, what stays: 30 streams x (2 shards, 100 bytes).
        assert!((streams - 30.0).abs() < 1e-9);
        assert!((write_shards - 60.0).abs() < 1e-9 && (write_store - 3000.0).abs() < 1e-9);
        // Part 2, what leaves again: 1/day x 30 days x ((10 - 2) shards, (1000 - 100) bytes).
        assert!((window_shards - 240.0).abs() < 1e-9 && (window_store - 27_000.0).abs() < 1e-9);
        // A write index larger than the whole stream (an odd median) never makes part 2 negative.
        for m in &mut v {
            m.write_shards = 20;
            m.write_store = 5000;
        }
        let Forecast::GrowsWithoutLimit {
            window_shards,
            window_store,
            ..
        } = analyze(&v, NOW)[0].forecast
        else {
            panic!()
        };
        assert_eq!((window_shards, window_store), (0.0, 0.0));
    }

    #[test]
    fn a_mixed_or_unknown_retention_forecasts_only_the_number_of_streams() {
        let v = daily("a-", 10, 0.5, Retention::Unknown);
        assert_eq!(
            analyze(&v, NOW)[0].forecast,
            Forecast::StreamsOnly {
                streams: 30.0,
                reason: "unknown"
            }
        );
        let mut v = daily("b-", 10, 0.5, Retention::After(7 * DAY_MS, Source::Ilm));
        v[0].retention = Retention::After(7 * DAY_MS, Source::Lifecycle);
        let g = &analyze(&v, NOW)[0];
        assert_eq!(g.retention, Retention::Mixed);
        assert_eq!(
            g.forecast,
            Forecast::StreamsOnly {
                streams: 30.0,
                reason: "mixed"
            }
        );
        let mut v = daily("c-", 10, 0.5, Retention::Forever);
        v[3].retention = Retention::After(7 * DAY_MS, Source::Ilm);
        assert_eq!(analyze(&v, NOW)[0].retention, Retention::Mixed);
    }

    #[test]
    fn within_one_kind_the_most_common_age_wins_and_a_tie_takes_the_longer() {
        let a = Retention::After(7 * DAY_MS, Source::Ilm);
        let b = Retention::After(30 * DAY_MS, Source::Ilm);
        let mk = |rs: &[Retention]| -> Retention {
            let ms: Vec<Member> = rs
                .iter()
                .enumerate()
                .map(|(i, r)| member(&format!("x-{i}"), 1.0, 1, 1, *r))
                .collect();
            group_retention(&ms.iter().collect::<Vec<_>>())
        };
        assert_eq!(mk(&[a, a, b]), a);
        assert_eq!(mk(&[a, b, b]), b);
        assert_eq!(mk(&[a, b]), b);
        assert_eq!(
            mk(&[Retention::Forever, Retention::Forever]),
            Retention::Forever
        );
        assert_eq!(mk(&[Retention::Unknown, a]), Retention::Mixed);
        assert_eq!(
            mk(&[a, Retention::After(DAY_MS, Source::Lifecycle)]),
            Retention::Mixed
        );
    }

    #[test]
    fn a_faster_growing_group_comes_before_a_larger_one_and_idle_groups_last() {
        let mut v = daily("small-", 3, 0.5, Retention::Forever);
        v.extend(daily("big-", 8, 0.5, Retention::Forever));
        v.extend(daily("idle-", 20, 20.0, Retention::Forever));
        let g = analyze(&v, NOW);
        assert_eq!(g[0].display, "small-<date>");
        assert_eq!(g[1].display, "big-<date>");
        assert_eq!(g[2].display, "idle-<date>");
    }

    /// A mix: `grow-` (3 streams, newest today), `busy-` (6 streams in 3 days), `big-old-`
    /// (9 streams, last one 10 days ago: not growing, not resolved), `gone-` (6 streams, last one
    /// 60 days ago: resolved).
    fn mixed() -> Vec<Group> {
        let mut v = daily("grow-", 3, 0.5, Retention::Forever);
        for i in 0..6 {
            v.push(member(
                &format!("busy-2026.11.{:02}", i + 1),
                (i / 2) as f64 + 0.5,
                2,
                100,
                Retention::Forever,
            ));
        }
        v.extend(daily("big-old-", 9, 10.0, Retention::Forever));
        v.extend(daily("gone-", 6, 60.0, Retention::Forever));
        analyze(&v, NOW)
    }

    #[test]
    fn growing_groups_come_first_by_new_per_day_then_by_size() {
        let g = mixed();
        let names: Vec<&str> = g.iter().map(|g| g.display.as_str()).collect();
        assert_eq!(
            names,
            [
                "busy-<date>",
                "grow-<date>",
                "big-old-<date>",
                "gone-<date>"
            ]
        );
        assert!(g[0].is_active() && g[1].is_active());
        assert!(!g[2].is_active() && !g[2].is_resolved());
        assert!(!g[3].is_active() && g[3].is_resolved());
    }

    #[test]
    fn filters_and_paging_are_applied_in_order() {
        let g = mixed();
        let f = |g: &Group| g.display.clone();
        let (all, n) = page(&g, Filter::default(), None, 0, 100, f);
        assert_eq!((all.len(), n), (4, 4));
        let (active, n) = page(
            &g,
            Filter {
                only_active: true,
                hide_resolved: false,
            },
            None,
            0,
            100,
            f,
        );
        assert_eq!((active.len(), n), (2, 2));
        let (live, n) = page(
            &g,
            Filter {
                only_active: false,
                hide_resolved: true,
            },
            None,
            0,
            100,
            f,
        );
        assert_eq!((live.len(), n), (3, 3));
        let (w, n) = page(&g, Filter::default(), None, 1, 2, f);
        assert_eq!(n, 4);
        assert_eq!(w[0].display, "grow-<date>");
        assert_eq!(w.len(), 2);
        let (w, n) = page(&g, Filter::default(), None, 10, 2, f);
        assert_eq!((w.len(), n), (0, 4));
    }

    #[test]
    fn paging_sorts_by_a_column_in_both_directions() {
        let g = mixed();
        let f = |g: &Group| g.display.clone();
        let (a, _) = page(&g, Filter::default(), Some(("members", false)), 0, 10, f);
        assert_eq!(a[0].display, "grow-<date>");
        assert_eq!(a[3].display, "big-old-<date>");
        let (d, _) = page(&g, Filter::default(), Some(("group", true)), 0, 10, f);
        assert_eq!(d[0].display, "grow-<date>");
        assert_eq!(d[3].display, "big-old-<date>");
        // an unknown key keeps the default order
        let (u, _) = page(&g, Filter::default(), Some(("nope", false)), 0, 10, f);
        assert_eq!(u[0].display, "busy-<date>");
        for key in SORT_KEYS {
            let (w, n) = page(&g, Filter::default(), Some((key, false)), 0, 10, f);
            assert_eq!((w.len(), n), (4, 4), "{key}");
        }
    }

    #[test]
    fn ignored_prefixes_match_the_start_of_the_base() {
        let p = vec![
            "logs-legacy-".to_owned(),
            " old- ".to_owned(),
            String::new(),
        ];
        assert!(is_ignored("logs-legacy-", &p));
        assert!(is_ignored("logs-legacy-app-", &p));
        assert!(is_ignored("old-x-", &p));
        assert!(!is_ignored("logs-", &p));
        assert!(!is_ignored("new-logs-legacy-", &p));
        assert!(!is_ignored("anything", &[String::new()]));
    }
}
