//! What the virtual users record, and how it is aggregated and printed.

use std::collections::BTreeMap;

/// One finished request.
pub struct Sample {
    pub label: &'static str,
    /// Milliseconds since the start of the run when the request was sent.
    pub t_ms: u32,
    /// Latency in microseconds, headers and the whole body included.
    pub us: u32,
    /// HTTP status, 0 for a transport error (timeout, refused, reset).
    pub status: u16,
    /// Bytes of the body as sent on the wire (compressed when the server compressed).
    pub bytes: u32,
    /// Whether this status was what the scenario expected.
    pub ok: bool,
}

/// What one event stream saw.
#[derive(Default)]
pub struct SseStats {
    pub opened: u32,
    pub hello_us: Vec<u32>,
    pub hello: u64,
    pub invalidate: u64,
    pub change: u64,
    pub reset: u64,
    pub error: u64,
    pub keepalive: u64,
    pub bytes: u64,
    /// The stream ended while the test was still running.
    pub drops: u32,
    /// Opened again after a drop.
    pub reconnects: u32,
    /// Waits of 35 s without a single byte (the keepalive comes every 15 s).
    pub stalls: u32,
    pub max_gap_ms: u32,
    /// Refusals when opening, by status (0: transport error).
    pub refused: BTreeMap<u16, u32>,
}

/// Everything one virtual user measured.
#[derive(Default)]
pub struct UserOut {
    pub samples: Vec<Sample>,
    pub streams: Vec<SseStats>,
    pub login_us: Option<u32>,
    pub login_429: u32,
    /// Login finished until the first screen (summary, indices, nodes, overview, grid) is loaded.
    pub open_us: Vec<u32>,
    /// The first `summary` of the session: it waits for the snapshot of the user.
    pub first_summary_us: Option<u32>,
    pub transport_errors: BTreeMap<String, u32>,
    pub actions: u64,
    pub mutations: u64,
}

pub fn percentile(sorted: &[u32], p: f64) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn ms(us: u32) -> f64 {
    f64::from(us) / 1000.0
}

/// One row of the per-endpoint table.
pub struct Row {
    pub label: &'static str,
    pub n: usize,
    pub p50: u32,
    pub p95: u32,
    pub p99: u32,
    pub max: u32,
    pub not_modified: usize,
    pub failed: usize,
    pub avg_bytes: u64,
}

/// Aggregates the samples that were sent at or after `from_ms` (the steady window).
pub fn rows(users: &[UserOut], from_ms: u32) -> Vec<Row> {
    let mut by: BTreeMap<&'static str, Vec<&Sample>> = BTreeMap::new();
    for u in users {
        for s in u.samples.iter().filter(|s| s.t_ms >= from_ms) {
            by.entry(s.label).or_default().push(s);
        }
    }
    by.into_iter()
        .map(|(label, v)| {
            let mut us: Vec<u32> = v.iter().map(|s| s.us).collect();
            us.sort_unstable();
            let bytes: u64 = v.iter().map(|s| u64::from(s.bytes)).sum();
            Row {
                label,
                n: v.len(),
                p50: percentile(&us, 0.50),
                p95: percentile(&us, 0.95),
                p99: percentile(&us, 0.99),
                max: us.last().copied().unwrap_or(0),
                not_modified: v.iter().filter(|s| s.status == 304).count(),
                failed: v.iter().filter(|s| !s.ok).count(),
                avg_bytes: bytes / v.len().max(1) as u64,
            }
        })
        .collect()
}

/// Counts of the statuses over the samples sent at or after `from_ms`, split into expected and
/// unexpected.
pub fn status_counts(
    users: &[UserOut],
    from_ms: u32,
) -> (BTreeMap<u16, usize>, BTreeMap<u16, usize>) {
    let (mut ok, mut bad) = (BTreeMap::new(), BTreeMap::new());
    for u in users {
        for s in u.samples.iter().filter(|s| s.t_ms >= from_ms) {
            *if s.ok { &mut ok } else { &mut bad }
                .entry(s.status)
                .or_insert(0) += 1;
        }
    }
    (ok, bad)
}

/// The requests that failed, by endpoint and status.
pub fn failures(users: &[UserOut]) -> BTreeMap<(&'static str, u16), usize> {
    let mut m = BTreeMap::new();
    for u in users {
        for s in u.samples.iter().filter(|s| !s.ok) {
            *m.entry((s.label, s.status)).or_insert(0) += 1;
        }
    }
    m
}

pub fn print_rows(rows: &[Row], window_s: f64) {
    println!(
        "| endpoint | n | req/s | p50 ms | p95 ms | p99 ms | max ms | 304 | failed | KB/req |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for r in rows {
        println!(
            "| {} | {} | {:.2} | {:.1} | {:.1} | {:.1} | {:.1} | {} | {} | {:.1} |",
            r.label,
            r.n,
            r.n as f64 / window_s,
            ms(r.p50),
            ms(r.p95),
            ms(r.p99),
            ms(r.max),
            r.not_modified,
            r.failed,
            r.avg_bytes as f64 / 1024.0,
        );
    }
}

/// The latency of every request of the window together (all endpoints).
pub fn overall(users: &[UserOut], from_ms: u32) -> (usize, u32, u32, u32) {
    let mut us: Vec<u32> = users
        .iter()
        .flat_map(|u| u.samples.iter().filter(|s| s.t_ms >= from_ms).map(|s| s.us))
        .collect();
    us.sort_unstable();
    (
        us.len(),
        percentile(&us, 0.50),
        percentile(&us, 0.95),
        percentile(&us, 0.99),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_of_a_small_set() {
        let v = [10, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 0.0), 10);
        assert_eq!(percentile(&v, 0.5), 30);
        assert_eq!(percentile(&v, 1.0), 50);
        assert_eq!(percentile(&[], 0.5), 0);
    }

    #[test]
    fn rows_only_count_the_window() {
        let sample = |t_ms, us, status, ok| Sample {
            label: "x",
            t_ms,
            us,
            status,
            bytes: 100,
            ok,
        };
        let user = UserOut {
            samples: vec![
                sample(0, 1, 200, true),
                sample(1000, 5000, 200, true),
                sample(2000, 7000, 500, false),
                sample(3000, 9000, 304, true),
            ],
            ..UserOut::default()
        };
        let r = rows(&[user], 1000);
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].n, r[0].failed, r[0].not_modified), (3, 1, 1));
        assert_eq!(r[0].max, 9000);
    }
}
