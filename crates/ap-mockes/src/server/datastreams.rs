//! Data streams of the mock: `GET _data_stream[/{name}]`, `GET _data_stream/_stats`, and
//! `POST _data_stream/_modify` (`add_backing_index` only), `POST {stream}/_rollover` (with
//! `dry_run` and the `max_age`, `max_docs`, and `max_primary_shard_size` conditions), and
//! `DELETE _data_stream/{name}` (drops the backing indices).
//!
//! The streams themselves are not stored; only the indices added to a stream with `_modify` are
//! (by name, in [`Members`]: an added index keeps its own name, as in Elasticsearch, and is listed
//! as the oldest backing index; one that is deleted drops out of the stream). A data stream is whatever the cluster's backing indices say: the indices
//! named `.ds-<stream>-<yyyy.mm.dd>-<generation>` (the generator names about one index in three
//! that way, see `generator::assign_data_streams`) are grouped by stream name, so deleting a
//! backing index changes the stream too. The rest of a stream (template, retention, status,
//! `hidden`) is computed from its name: about 40% are managed by ILM, 40% by the data stream
//! lifecycle (some with a retention), the rest by neither. Dot-prefixed streams are hidden.
//!
//! `_data_stream/_stats` waits `APERIO_MOCK_DS_STATS_DELAY_MS` milliseconds (default 0) to
//! imitate the slow call on a big cluster. A restricted account sees the streams whose name starts
//! with a visible prefix; the backing indices are hidden from it the same way as any other index.

use std::collections::BTreeMap;
use std::sync::Mutex;

use axum::routing::{get, post};

use super::*;
use crate::filter::glob_match;
use crate::generator::{DAY_MS, Health, NOW_MS, date_dots, split_backing_name, uuid_string};

const POLICIES: [&str; 4] = [
    "ap-hot-warm-delete",
    "ap-rollover-only",
    "ap-delete-after-30d",
    "ap-cold-tier",
];
const TEMPLATES: [&str; 3] = ["mock-ds", "mock-logs-ds", "mock-metrics-ds"];
const RETENTIONS: [&str; 3] = ["7d", "30d", "90d"];

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_data_stream", get(list))
        .route("/_data_stream/_stats", get(stats))
        .route("/_data_stream/_modify", post(modify))
        .route(
            "/_data_stream/{name}",
            get(get_streams).delete(delete_stream),
        )
        .route("/{stream}/_rollover", post(rollover))
}

/// The indices added to streams with `_data_stream/_modify`: stream name to index names, oldest
/// addition last (the newest addition is listed first, as the oldest backing index).
#[derive(Default)]
pub struct Members(Mutex<BTreeMap<String, Vec<String>>>);

impl Members {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Vec<String>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn hash(name: &str) -> u64 {
    mix(name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    }))
}

enum Retention {
    Ilm(&'static str),
    Dsl(Option<&'static str>),
    None,
}

struct Stream {
    name: String,
    /// Positions in `Cluster::indices`, oldest generation first.
    backing: Vec<u32>,
    generation: u64,
    hash: u64,
}

impl Stream {
    fn retention(&self) -> Retention {
        use crate::dated::{DemoRetention, demo_retention};
        match demo_retention(&self.name) {
            Some(DemoRetention::Lifecycle30d) => return Retention::Dsl(Some("30d")),
            Some(DemoRetention::Nothing) => return Retention::None,
            Some(DemoRetention::Ilm30d) => return Retention::Ilm("ap-delete-after-30d"),
            None => {}
        }
        match self.hash % 10 {
            0..=3 => Retention::Ilm(POLICIES[(self.hash / 10 % 4) as usize]),
            4..=6 => Retention::Dsl(Some(RETENTIONS[(self.hash / 10 % 3) as usize])),
            7 => Retention::Dsl(None),
            _ => Retention::None,
        }
    }

    fn hidden(&self) -> bool {
        // The dated streams (see `dated.rs`) carry a date in the name, so a hash of the name would hide a
        // different one each day; they stay visible so that the group counts are the same every day.
        self.name.starts_with('.')
            || (!self.name.contains("-dated-") && (self.hash / 100).is_multiple_of(97))
    }

    fn system(&self) -> bool {
        self.name.starts_with('.') && (self.hash / 100).is_multiple_of(4)
    }

    fn template(&self) -> &'static str {
        TEMPLATES[(self.hash / 1000 % 3) as usize]
    }

    fn status(&self, c: &Cluster) -> &'static str {
        let worst = self
            .backing
            .iter()
            .filter_map(|&i| c.indices[i as usize].health)
            .max_by_key(|h| match h {
                Health::Green => 0,
                Health::Yellow => 1,
                Health::Red => 2,
            });
        match worst {
            Some(Health::Red) => "RED",
            Some(Health::Yellow) => "YELLOW",
            _ => "GREEN",
        }
    }

    fn to_json(&self, c: &Cluster) -> Value {
        let (policy, lifecycle) = match self.retention() {
            Retention::Ilm(p) => (Some(p), None),
            Retention::Dsl(Some(r)) => (None, Some(json!({"enabled": true, "data_retention": r}))),
            Retention::Dsl(None) => (None, Some(json!({"enabled": true}))),
            Retention::None => (None, None),
        };
        let indices: Vec<Value> = self
            .backing
            .iter()
            .map(|&i| {
                let idx = &c.indices[i as usize];
                let mut item = json!({
                    "index_name": idx.name,
                    "index_uuid": uuid_string(idx.uuid),
                    "prefer_ilm": true,
                    "managed_by": if policy.is_some() { "Index Lifecycle Management" }
                        else if lifecycle.is_some() { "Data stream lifecycle" } else { "Unmanaged" },
                });
                if let Some(p) = policy {
                    item["ilm_policy"] = json!(p);
                }
                item
            })
            .collect();
        let mut out = json!({
            "name": self.name,
            "timestamp_field": {"name": "@timestamp"},
            "indices": indices,
            "generation": self.generation,
            "status": self.status(c),
            "template": self.template(),
            "next_generation_managed_by": if policy.is_some() { "Index Lifecycle Management" }
                else if lifecycle.is_some() { "Data stream lifecycle" } else { "Unmanaged" },
            "prefer_ilm": true,
            "hidden": self.hidden(),
            "system": self.system(),
            "allow_custom_routing": false,
            "replicated": false,
        });
        if let Some(p) = policy {
            out["ilm_policy"] = json!(p);
        }
        if let Some(l) = lifecycle {
            out["lifecycle"] = l;
        }
        out
    }

    /// Epoch milliseconds of the newest document, 0 for a stream without documents.
    fn maximum_timestamp(&self, c: &Cluster) -> i64 {
        if (self.hash / 7).is_multiple_of(12) {
            return 0;
        }
        let newest = &c.indices[*self.backing.last().unwrap_or(&0) as usize];
        let ago = (self.hash / 13 % DAY_MS as u64) as i64;
        let span = (self.hash / 17 % (30 * DAY_MS as u64)) as i64;
        (NOW_MS - ago).min(newest.created_ms + 1 + span)
    }
}

/// The streams of the cluster, sorted by name: the ones the backing index names describe, with
/// the indices added by `_modify` in front of their backing list.
fn streams(c: &Cluster, members: &Members) -> Vec<Stream> {
    let mut by_name: BTreeMap<&str, Vec<(u64, u32)>> = BTreeMap::new();
    for (i, idx) in c.indices.iter().enumerate() {
        if let Some((stream, generation)) = split_backing_name(&idx.name) {
            by_name
                .entry(stream)
                .or_default()
                .push((generation, i as u32));
        }
    }
    let added = members.lock().clone();
    by_name
        .into_iter()
        .map(|(name, mut derived)| {
            derived.sort_unstable();
            let generation = derived.last().map_or(0, |m| m.0);
            let mut backing: Vec<u32> = added
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|n| c.find_index(n))
                .collect();
            backing.extend(derived.into_iter().map(|m| m.1));
            Stream {
                name: name.to_owned(),
                generation,
                backing,
                hash: hash(name),
            }
        })
        .collect()
}

/// The streams matching the comma list `expr` (wildcards allowed) that the account may see.
fn matching(st: &AppState, c: &Cluster, expr: Option<&str>) -> Vec<Stream> {
    let restrict = st.restrict();
    let patterns: Vec<&str> = expr
        .map(|e| {
            e.split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect()
        })
        .unwrap_or_default();
    streams(c, &st.datastreams)
        .into_iter()
        .filter(|s| restrict.is_visible(&s.name))
        .filter(|s| patterns.is_empty() || patterns.iter().any(|p| glob_match(p, &s.name)))
        .collect()
}

async fn list(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let value = blocking(move || {
        let c = st.snapshot_full();
        let items: Vec<Value> = matching(&st, &c, None)
            .iter()
            .map(|s| s.to_json(&c))
            .collect();
        json!({"data_streams": items})
    })
    .await?;
    Ok(ok_json(value, &q))
}

async fn get_streams(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot_full();
        let found = matching(&st, &c, Some(&name));
        if found.is_empty() && !name.contains('*') {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "resource_not_found_exception",
                format!("data_streams matching [{name}] not found"),
            ));
        }
        let items: Vec<Value> = found.iter().map(|s| s.to_json(&c)).collect();
        Ok(json!({"data_streams": items}))
    })
    .await??;
    Ok(ok_json(value, &q))
}

/// `POST _data_stream/_modify`: every `add_backing_index` action is checked first and then all of
/// them are applied, or none (Elasticsearch applies one cluster state update). The errors follow
/// Elasticsearch: an unknown stream or index is a 404, an index that already backs a stream a 400.
async fn modify(State(st): Shared, body: axum::body::Bytes) -> Result<Response, ApiError> {
    let value = blocking(move || -> Result<Value, ApiError> {
        let parsed: Value = serde_json::from_slice(&body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "x_content_parse_exception",
                format!("invalid body: {e}"),
            )
        })?;
        let actions = parsed
            .get("actions")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request("the body needs a non-empty [actions] array")
            })?;
        let c = st.snapshot_full();
        let known = streams(&c, &st.datastreams);
        let mut planned: Vec<(String, String)> = Vec::new();
        for action in actions {
            let Some(add) = action.get("add_backing_index") else {
                return Err(ApiError::bad_request(
                    "only [add_backing_index] actions are supported by the mock",
                ));
            };
            let text = |k: &str| add.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
            let (Some(stream), Some(index)) = (text("data_stream"), text("index")) else {
                return Err(ApiError::bad_request(
                    "[add_backing_index] needs [data_stream] and [index]",
                ));
            };
            if !known.iter().any(|s| s.name == stream) {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "resource_not_found_exception",
                    format!("data stream [{stream}] not found"),
                ));
            }
            if c.find_index(index).is_none() {
                return Err(ApiError::index_not_found(index));
            }
            let owner = known
                .iter()
                .find(|s| {
                    s.backing
                        .iter()
                        .any(|&i| c.indices[i as usize].name == index)
                })
                .map(|s| s.name.clone())
                .or_else(|| planned.iter().find(|(_, i)| i == index).map(|(s, _)| s.clone()));
            if let Some(owner) = owner {
                return Err(ApiError::bad_request(format!(
                    "cannot add index [{index}] to data stream [{stream}] because it is already a backing index on data stream [{owner}]"
                )));
            }
            planned.push((stream.to_owned(), index.to_owned()));
        }
        let mut members = st.datastreams.lock();
        for (stream, index) in planned {
            members.entry(stream).or_default().insert(0, index);
        }
        Ok(json!({"acknowledged": true}))
    })
    .await??;
    Ok(ok_json(value, &HashMap::new()))
}

/// The wait of `_data_stream/_stats`, from `APERIO_MOCK_DS_STATS_DELAY_MS`.
fn stats_delay() -> std::time::Duration {
    let ms = std::env::var("APERIO_MOCK_DS_STATS_DELAY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    std::time::Duration::from_millis(ms)
}

async fn stats(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let delay = stats_delay();
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let value = blocking(move || {
        let c = st.snapshot_full();
        let found = matching(&st, &c, None);
        let mut total_backing = 0usize;
        let mut total_store = 0u64;
        let items: Vec<Value> = found
            .iter()
            .map(|s| {
                let store: u64 = s.backing.iter().map(|&i| c.indices[i as usize].store).sum();
                total_backing += s.backing.len();
                total_store += store;
                json!({
                    "data_stream": s.name,
                    "backing_indices": s.backing.len(),
                    "store_size_bytes": store,
                    "maximum_timestamp": s.maximum_timestamp(&c),
                })
            })
            .collect();
        json!({
            "_shards": {"total": total_backing * 2, "successful": total_backing * 2, "failed": 0},
            "data_stream_count": found.len(),
            "backing_indices": total_backing,
            "total_store_size_bytes": total_store,
            "data_streams": items,
        })
    })
    .await?;
    Ok(ok_json(value, &q))
}

fn not_found_stream(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "resource_not_found_exception",
        format!("data_streams matching [{name}] not found"),
    )
}

/// `DELETE _data_stream/{name}`: one stream (the mock refuses a wildcard) and all its backing
/// indices.
async fn delete_stream(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    blocking(move || -> Result<(), ApiError> {
        if name.contains('*') {
            return Err(ApiError::bad_request(
                "the mock deletes one data stream by its exact name",
            ));
        }
        st.update(|c| {
            let found = matching(&st, c, Some(&name));
            let stream = found
                .iter()
                .find(|s| s.name == name)
                .ok_or_else(|| not_found_stream(&name))?;
            let mut mask = vec![false; c.indices.len()];
            for &i in &stream.backing {
                mask[i as usize] = true;
            }
            c.delete_indices(&mask);
            st.datastreams.lock().remove(&name);
            Ok(())
        })
    })
    .await??;
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

/// An Elasticsearch time value in milliseconds (`7d`, `12h`, `30m`, `10s`, `500ms`).
fn parse_millis(v: &str) -> Option<i64> {
    let digits = v.chars().take_while(char::is_ascii_digit).count();
    let n: i64 = v[..digits].parse().ok()?;
    let unit = match &v[digits..] {
        "d" => DAY_MS,
        "h" => 3_600_000,
        "m" => 60_000,
        "s" => 1000,
        "ms" => 1,
        _ => return None,
    };
    Some(n * unit)
}

/// An Elasticsearch byte value (`50gb`, `500mb`, `1.5tb`).
fn parse_bytes(v: &str) -> Option<f64> {
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let n: f64 = v[..end].parse().ok()?;
    let unit: f64 = match &v[end..] {
        "b" => 1.0,
        "kb" => 1024.0,
        "mb" => 1024.0 * 1024.0,
        "gb" => 1024.0 * 1024.0 * 1024.0,
        "tb" => 1024.0f64.powi(4),
        "pb" => 1024.0f64.powi(5),
        _ => return None,
    };
    Some(n * unit)
}

/// `POST {stream}/_rollover[?dry_run=true]` with optional `conditions`. Without conditions the
/// stream rolls over; with them only when at least one is met. A real rollover adds the next
/// generation as a new write index (`.ds-<stream>-<date>-<generation>`); a dry run changes nothing.
async fn rollover(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let dry_run = flag(&q.0, "dry_run");
    let value = blocking(move || -> Result<Value, ApiError> {
        let parsed: Value = if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body).map_err(|e| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "x_content_parse_exception",
                    format!("invalid body: {e}"),
                )
            })?
        };
        let conditions = parsed
            .get("conditions")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let plan = |c: &Cluster| -> Result<RolloverPlan, ApiError> {
            let found = matching(&st, c, Some(&name));
            let stream = found
                .iter()
                .find(|s| s.name == name)
                .ok_or_else(|| not_found_stream(&name))?;
            let write = &c.indices[*stream.backing.last().unwrap_or(&0) as usize];
            let mut met = Vec::new();
            for (key, value) in &conditions {
                let text = value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string());
                let ok = match key.as_str() {
                    "max_age" => {
                        let limit = parse_millis(&text).ok_or_else(|| {
                            ApiError::bad_request(format!(
                                "failed to parse [max_age] value [{text}]"
                            ))
                        })?;
                        NOW_MS - write.created_ms >= limit
                    }
                    "max_docs" => {
                        let limit = value
                            .as_u64()
                            .ok_or_else(|| ApiError::bad_request("[max_docs] must be a number"))?;
                        write.docs >= limit
                    }
                    "max_primary_shard_size" => {
                        let limit = parse_bytes(&text).ok_or_else(|| {
                            ApiError::bad_request(format!(
                                "failed to parse [max_primary_shard_size] value [{text}]"
                            ))
                        })?;
                        write.pri_store as f64 / f64::from(write.pri.max(1)) >= limit
                    }
                    other => {
                        return Err(ApiError::bad_request(format!(
                            "unknown condition [{other}]"
                        )));
                    }
                };
                met.push((format!("[{key}: {text}]"), ok));
            }
            let roll = met.is_empty() || met.iter().any(|(_, ok)| *ok);
            let new_name = format!(
                ".ds-{}-{}-{:06}",
                stream.name,
                date_dots(NOW_MS.div_euclid(DAY_MS)),
                stream.generation + 1
            );
            Ok((
                write.name.clone(),
                new_name,
                roll,
                met,
                write.pri,
                write.rep,
            ))
        };
        let (old, new, roll, met, pri, rep) = if dry_run {
            plan(&st.snapshot_full())?
        } else {
            st.update(|c| {
                let planned = plan(c)?;
                if planned.2 {
                    c.add_index(&planned.1, planned.4, planned.5);
                }
                Ok::<_, ApiError>(planned)
            })?
        };
        let _ = (pri, rep);
        let conditions: serde_json::Map<String, Value> =
            met.into_iter().map(|(k, v)| (k, json!(v))).collect();
        Ok(json!({
            "acknowledged": roll && !dry_run,
            "shards_acknowledged": roll && !dry_run,
            "old_index": old,
            "new_index": new,
            "rolled_over": roll && !dry_run,
            "dry_run": dry_run,
            "lazy": false,
            "conditions": conditions,
        }))
    })
    .await??;
    Ok(ok_json(value, &q.0))
}

/// What a rollover would do: stream, old index, rolled over or not, conditions, shards, replicas.
type RolloverPlan = (String, String, bool, Vec<(String, bool)>, u16, u8);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::{GenOptions, generate};

    fn cluster(indices: usize) -> Cluster {
        generate(&GenOptions {
            indices,
            nodes: 12,
            ..GenOptions::default()
        })
    }

    #[test]
    fn backing_names_split_into_stream_and_generation() {
        assert_eq!(
            split_backing_name(".ds-logs-app-2026.10.01-000007"),
            Some(("logs-app", 7))
        );
        assert_eq!(
            split_backing_name(".ds-.internal.logs-x-2026.10.01-000001"),
            Some((".internal.logs-x", 1))
        );
        assert_eq!(split_backing_name("logs-app-2026.10.01-000007"), None);
        assert_eq!(split_backing_name(".ds-logs-nodate"), None);
    }

    #[test]
    fn every_preset_has_streams_with_two_to_twelve_backing_indices() {
        for n in [60, 400, 5_000] {
            let c = cluster(n);
            let found = streams(&c, &Members::default());
            assert!(found.len() >= 3, "{n} indices: {} streams", found.len());
            for s in &found {
                assert!((2..=12).contains(&s.backing.len()), "{}", s.name);
                assert!(s.generation >= s.backing.len() as u64);
                for w in s.backing.windows(2) {
                    assert!(
                        c.indices[w[0] as usize].created_ms <= c.indices[w[1] as usize].created_ms
                    );
                }
            }
            assert_eq!(c.indices.len(), n);
        }
    }

    #[test]
    fn the_big_preset_has_about_three_thousand_streams_some_hidden() {
        let c = generate(&GenOptions::default());
        let found = streams(&c, &Members::default());
        assert!((2_500..=3_500).contains(&found.len()), "{}", found.len());
        assert!(found.iter().any(|s| s.name.starts_with('.')));
        assert!(
            found
                .iter()
                .any(|s| matches!(s.retention(), Retention::Ilm(_)))
        );
        assert!(
            found
                .iter()
                .any(|s| matches!(s.retention(), Retention::Dsl(Some(_))))
        );
        assert!(
            found
                .iter()
                .any(|s| matches!(s.retention(), Retention::None))
        );
    }
}
