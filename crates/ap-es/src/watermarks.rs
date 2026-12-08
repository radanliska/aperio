//! The disk allocation watermarks of a cluster (`cluster.routing.allocation.disk.*`): reading
//! them once, the used space at which a node reaches each of them, and the distance to the next.
//!
//! Elasticsearch states a watermark either as used space (`85%`, or the ratio `0.85`) or as free
//! space (`500gb`). A percentage can be capped by `max_headroom`: the free space needed never
//! exceeds it, which matters on big disks (defaults 200 GB, 150 GB, and 100 GB for low, high, and
//! flood stage). The marks are turned into "used bytes at which this disk reaches the mark" per
//! node, which is what the Nodes table and the capacity planner compare the real use to.

use ap_api::{DiskMarks, WatermarkMark, Watermarks};
use serde_json::Value;

use crate::client::{BasicAuth, EsClient};
use crate::error::EsError;
use crate::relocating::{lookup, scalar};

/// One request, cached per (cluster, user). `filter_path` keeps only the disk allocation settings
/// (both the nested and the flat form).
pub const PATH: &str =
    "/_cluster/settings?include_defaults=true&filter_path=*.cluster.routing.allocation.disk.*";

const PREFIX: &str = "cluster.routing.allocation.disk";
const GIB: u64 = 1 << 30;

/// The defaults of Elasticsearch 8 and 9, used when the cluster's own values cannot be read.
pub fn defaults(note: Option<&str>) -> Watermarks {
    let mark = |raw: &str, pct: f64, headroom: u64| WatermarkMark {
        raw: raw.to_owned(),
        kind: "percent".to_owned(),
        percent: Some(pct),
        bytes: None,
        max_headroom_bytes: Some(headroom * GIB),
    };
    Watermarks {
        enabled: true,
        source: "default".to_owned(),
        note: note.map(str::to_owned),
        low: mark("85%", 85.0, 200),
        high: mark("90%", 90.0, 150),
        flood: mark("95%", 95.0, 100),
    }
}

/// Parses a size such as `500gb`, `1.5GB`, `20b` (binary units, as Elasticsearch counts them).
pub fn parse_bytes(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (num, unit) = t.split_at(split);
    let factor: f64 = match unit.trim() {
        "b" => 1.0,
        "kb" | "k" => 1024.0,
        "mb" | "m" => 1024.0 * 1024.0,
        "gb" | "g" => GIB as f64,
        "tb" | "t" => (GIB as f64) * 1024.0,
        "pb" | "p" => (GIB as f64) * 1024.0 * 1024.0,
        _ => return None,
    };
    let n: f64 = num.parse().ok()?;
    (n.is_finite() && n >= 0.0).then_some((n * factor) as u64)
}

/// Parses one watermark value; `headroom` is its `max_headroom` text, when the cluster has one.
fn parse_mark(raw: &str, headroom: Option<&str>) -> Option<WatermarkMark> {
    let raw = raw.trim();
    let headroom_bytes = headroom
        .map(str::trim)
        .filter(|h| !h.is_empty() && *h != "-1")
        .and_then(parse_bytes);
    if let Some(p) = raw.strip_suffix('%') {
        let pct: f64 = p.trim().parse().ok()?;
        if !(0.0..=100.0).contains(&pct) {
            return None;
        }
        return Some(WatermarkMark {
            raw: raw.to_owned(),
            kind: "percent".to_owned(),
            percent: Some(pct),
            bytes: None,
            max_headroom_bytes: headroom_bytes,
        });
    }
    if let Ok(ratio) = raw.parse::<f64>() {
        if !(0.0..=1.0).contains(&ratio) {
            return None;
        }
        return Some(WatermarkMark {
            raw: raw.to_owned(),
            kind: "percent".to_owned(),
            percent: Some(ratio * 100.0),
            bytes: None,
            max_headroom_bytes: headroom_bytes,
        });
    }
    let bytes = parse_bytes(raw)?;
    Some(WatermarkMark {
        raw: raw.to_owned(),
        kind: "bytes".to_owned(),
        percent: None,
        bytes: Some(bytes),
        max_headroom_bytes: None,
    })
}

/// The effective value of one key: transient, else persistent, else default.
fn effective(body: &Value, key: &str) -> Option<String> {
    ["transient", "persistent", "defaults"]
        .into_iter()
        .find_map(|source| {
            body.get(source)
                .and_then(|v| lookup(v, key))
                .and_then(scalar)
        })
}

/// The watermarks from a `GET _cluster/settings?include_defaults=true` body (nested or flat).
/// `None` when a watermark is missing or cannot be parsed; the caller then assumes the defaults.
pub fn from_settings(body: &Value) -> Option<Watermarks> {
    let mark = |name: &str| {
        let value = effective(body, &format!("{PREFIX}.watermark.{name}"))?;
        let headroom = effective(body, &format!("{PREFIX}.watermark.{name}.max_headroom"));
        parse_mark(&value, headroom.as_deref())
    };
    let enabled = effective(body, &format!("{PREFIX}.threshold_enabled"))
        .is_none_or(|v| !v.trim().eq_ignore_ascii_case("false"));
    Some(Watermarks {
        enabled,
        source: "cluster".to_owned(),
        note: None,
        low: mark("low")?,
        high: mark("high")?,
        flood: mark("flood_stage")?,
    })
}

/// Reads the watermarks (no caching). A 403 (the account may not read the cluster settings)
/// yields the defaults, labeled; any other failure is returned (the caller falls back too, but
/// does not keep it for long).
pub async fn fetch(client: &EsClient, auth: &BasicAuth) -> Result<Watermarks, EsError> {
    match client.get_json::<Value>(auth, PATH).await {
        Ok(body) => Ok(from_settings(&body).unwrap_or_else(|| {
            defaults(Some(
                "the watermark settings of the cluster could not be understood",
            ))
        })),
        Err(EsError::Forbidden(_)) => Ok(defaults(Some(
            "this account may not read the cluster settings",
        ))),
        Err(e) => Err(e),
    }
}

/// The fallback for a failed read other than a refusal.
pub fn unreadable() -> Watermarks {
    defaults(Some("the cluster settings could not be read"))
}

/// Used bytes at which a disk of `total` bytes reaches `mark`.
pub fn used_at(mark: &WatermarkMark, total: u64) -> u64 {
    let free_needed = match (mark.percent, mark.bytes) {
        (Some(p), _) => {
            let by_share = (total as f64 * (1.0 - p / 100.0)).max(0.0) as u64;
            mark.max_headroom_bytes
                .map_or(by_share, |h| by_share.min(h))
        }
        (None, Some(b)) => b,
        (None, None) => 0,
    };
    total.saturating_sub(free_needed)
}

/// The marks of a disk of `total` bytes; `None` when the cluster does not apply watermarks.
pub fn marks_for(w: &Watermarks, total: u64) -> Option<DiskMarks> {
    w.enabled.then(|| DiskMarks {
        low: used_at(&w.low, total),
        high: used_at(&w.high, total),
        flood: used_at(&w.flood, total),
    })
}

/// Bytes between the used space and the next mark that is not reached yet (low, then high, then
/// flood stage); negative once every mark is passed (how far past flood stage).
pub fn distance_to_next(used: u64, m: &DiskMarks) -> i64 {
    let used = used as i128;
    let next = [m.low, m.high, m.flood]
        .into_iter()
        .map(i128::from)
        .find(|&t| used < t)
        .unwrap_or(i128::from(m.flood));
    (next - used).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// The "To watermark" cell as the Nodes screen writes it (`12 GB to low`, `over low, 3 GB to high`,
/// `over flood stage`), for the free-text filter.
pub fn to_mark_text(used: u64, m: &DiskMarks) -> String {
    const NAMES: [&str; 3] = ["low", "high", "flood stage"];
    let marks = [m.low, m.high, m.flood];
    let passed = marks.iter().take_while(|&&t| used >= t).count();
    if passed >= 3 {
        return "over flood stage".to_owned();
    }
    let room = format!(
        "{} to {}",
        crate::search::format_bytes((marks[passed] - used) as f64),
        NAMES[passed]
    );
    if passed == 0 {
        room
    } else {
        format!("over {}, {room}", NAMES[passed - 1])
    }
}

/// A stable fingerprint of the content, for the ETag of a window that carries the marks.
pub fn fingerprint(w: &Watermarks) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    w.enabled.hash(&mut h);
    w.source.hash(&mut h);
    for m in [&w.low, &w.high, &w.flood] {
        m.raw.hash(&mut h);
        m.max_headroom_bytes.hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TB: u64 = GIB * 1024;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_bytes("500gb"), Some(500 * GIB));
        assert_eq!(parse_bytes("1.5GB"), Some(GIB + GIB / 2));
        assert_eq!(parse_bytes("20b"), Some(20));
        assert_eq!(parse_bytes("2tb"), Some(2 * TB));
        assert_eq!(parse_bytes("gb"), None);
        assert_eq!(parse_bytes("12"), None);
        assert_eq!(parse_bytes("-1"), None);
        assert_eq!(parse_bytes("5 parsecs"), None);
    }

    #[test]
    fn parses_the_three_forms() {
        let p = parse_mark("85%", Some("200GB")).unwrap();
        assert_eq!((p.kind.as_str(), p.percent), ("percent", Some(85.0)));
        assert_eq!(p.max_headroom_bytes, Some(200 * GIB));
        let r = parse_mark("0.9", None).unwrap();
        assert_eq!(r.percent.map(|v| (v * 1000.0).round()), Some(90_000.0));
        let b = parse_mark("500gb", Some("100gb")).unwrap();
        assert_eq!((b.kind.as_str(), b.bytes), ("bytes", Some(500 * GIB)));
        assert_eq!(
            b.max_headroom_bytes, None,
            "headroom only caps a percentage"
        );
        assert!(parse_mark("150%", None).is_none());
        assert!(parse_mark("lots", None).is_none());
        assert_eq!(
            parse_mark("90%", Some("-1")).unwrap().max_headroom_bytes,
            None
        );
    }

    #[test]
    fn marks_of_a_disk() {
        let w = defaults(None);
        // 1 TB disk: 15 % free = 153.6 GB < 200 GB headroom, so the share decides.
        let m = marks_for(&w, TB).unwrap();
        assert_eq!(m.low, TB - TB * 15 / 100);
        assert_eq!(m.high, TB - TB / 10);
        assert_eq!(m.flood, TB - TB / 20);
        // 10 TB disk: the headroom caps the free space needed (200, 150, 100 GB).
        let m = marks_for(&w, 10 * TB).unwrap();
        assert_eq!(m.low, 10 * TB - 200 * GIB);
        assert_eq!(m.high, 10 * TB - 150 * GIB);
        assert_eq!(m.flood, 10 * TB - 100 * GIB);
        // Disabled decider: no marks.
        let mut off = defaults(None);
        off.enabled = false;
        assert!(marks_for(&off, TB).is_none());
    }

    #[test]
    fn free_bytes_marks() {
        let body = json!({"persistent": {"cluster": {"routing": {"allocation": {"disk": {"watermark": {
            "low": "500gb", "high": "300gb", "flood_stage": "100gb"}}}}}}});
        let w = from_settings(&body).unwrap();
        assert_eq!(w.source, "cluster");
        let m = marks_for(&w, 2 * TB).unwrap();
        assert_eq!(m.low, 2 * TB - 500 * GIB);
        assert_eq!(m.high, 2 * TB - 300 * GIB);
        assert_eq!(m.flood, 2 * TB - 100 * GIB);
        // A disk smaller than the free space needed is over every mark from the start.
        assert_eq!(marks_for(&w, 50 * GIB).unwrap().low, 0);
    }

    #[test]
    fn reads_nested_flat_and_conflicting_shapes_with_precedence() {
        let nested = json!({
            "defaults": {"cluster": {"routing": {"allocation": {"disk": {
                "threshold_enabled": "true",
                "watermark": {"low": "85%", "high": "90%", "flood_stage": "95%",
                              "flood_stage.frozen": "95%", "low.max_headroom": "200gb"}}}}}},
            "transient": {"cluster": {"routing": {"allocation": {"disk": {"watermark": {"high": "92%"}}}}}},
            "persistent": {"cluster": {"routing": {"allocation": {"disk": {"watermark": {"high": "91%", "low": "80%"}}}}}},
        });
        let w = from_settings(&nested).unwrap();
        assert_eq!(w.low.raw, "80%", "persistent beats default");
        assert_eq!(w.high.raw, "92%", "transient beats persistent");
        assert_eq!(w.flood.raw, "95%");
        assert_eq!(w.low.max_headroom_bytes, Some(200 * GIB));
        let flat = json!({"defaults": {
            "cluster.routing.allocation.disk.watermark.low": "85%",
            "cluster.routing.allocation.disk.watermark.high": "90%",
            "cluster.routing.allocation.disk.watermark.flood_stage": "95%",
            "cluster.routing.allocation.disk.threshold_enabled": "false"}});
        let w = from_settings(&flat).unwrap();
        assert!(!w.enabled);
    }

    #[test]
    fn incomplete_or_garbled_settings_give_none() {
        assert!(from_settings(&json!({})).is_none());
        let bad = json!({"defaults": {
            "cluster.routing.allocation.disk.watermark.low": "soon",
            "cluster.routing.allocation.disk.watermark.high": "90%",
            "cluster.routing.allocation.disk.watermark.flood_stage": "95%"}});
        assert!(from_settings(&bad).is_none());
    }

    #[test]
    fn distance_to_the_next_mark() {
        let m = DiskMarks {
            low: 850,
            high: 900,
            flood: 950,
        };
        assert_eq!(distance_to_next(800, &m), 50);
        assert_eq!(distance_to_next(850, &m), 50, "at low: the next is high");
        assert_eq!(distance_to_next(899, &m), 1);
        assert_eq!(distance_to_next(900, &m), 50, "at high: the next is flood");
        assert_eq!(distance_to_next(950, &m), 0);
        assert_eq!(distance_to_next(1000, &m), -50, "past flood stage");
    }

    #[test]
    fn fingerprint_follows_the_content() {
        let a = defaults(None);
        let mut b = defaults(None);
        assert_eq!(fingerprint(&a), fingerprint(&b));
        b.high.raw = "91%".into();
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }
}
