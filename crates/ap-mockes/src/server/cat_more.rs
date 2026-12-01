//! The `_cat` APIs other than indices, shards, and nodes (which have their own module), so the
//! Cat browser can be tested against all of them. Small tables are fixed; the per-shard ones
//! (`recovery`, `segments`) have one row per shard copy and are written straight into the body.

use super::*;
use crate::filter::glob_match;
use crate::generator::{ShardState, iso_millis};

pub(super) type CellFn = Box<dyn Fn(usize, usize, &mut String) + Send>;

pub(super) struct Spec {
    pub(super) cols: &'static [&'static str],
    pub(super) rows: usize,
    pub(super) cell: CellFn,
}

fn n(out: &mut String, v: impl std::fmt::Display) {
    use std::fmt::Write as _;
    let _ = write!(out, "{v}");
}

/// Node row helper shared by the per-node tables.
fn node_tables(c: &Arc<Cluster>, api: &str) -> Option<Spec> {
    let c = Arc::clone(c);
    Some(match api {
        "allocation" => {
            let mut shards = vec![0u64; c.nodes.len()];
            for s in &c.shards {
                if s.node != NO_NODE {
                    shards[s.node as usize] += 1;
                }
            }
            Spec {
                cols: &[
                    "shards",
                    "shards.undesired",
                    "write_load.forecast",
                    "disk.indices.forecast",
                    "disk.indices",
                    "disk.used",
                    "disk.avail",
                    "disk.total",
                    "disk.percent",
                    "host",
                    "ip",
                    "node",
                    "node.role",
                ],
                rows: c.nodes.len(),
                cell: Box::new(move |r, col, out| {
                    let node = &c.nodes[r];
                    let used = node.disk_used();
                    match col {
                        0 => n(out, shards[r]),
                        1 => n(out, 0),
                        2 => out.push_str("0.0"),
                        3 | 4 => n(out, used / 2),
                        5 => n(out, used),
                        6 => n(out, node.disk_total - used),
                        7 => n(out, node.disk_total),
                        8 => n(out, node.disk_used_pct_x100 / 100),
                        9 | 10 => out.push_str(&node.ip),
                        11 => out.push_str(&node.name),
                        _ => out.push_str(node.roles),
                    }
                }),
            }
        }
        "nodeattrs" => Spec {
            cols: &["node", "host", "ip", "attr", "value"],
            rows: c.nodes.len() * 4,
            cell: Box::new(move |r, col, out| {
                let node = &c.nodes[r / 4];
                match col {
                    0 => out.push_str(&node.name),
                    1 | 2 => out.push_str(&node.ip),
                    3 => out.push_str(
                        [
                            "ml.machine_memory",
                            "xpack.installed",
                            "ml.max_jvm_size",
                            "zone",
                        ][r % 4],
                    ),
                    _ => match r % 4 {
                        0 => n(out, node.ram_total),
                        1 => out.push_str("true"),
                        2 => n(out, node.heap_max),
                        _ => out.push_str(super::detail::zone_of(r / 4)),
                    },
                }
            }),
        },
        "fielddata" => Spec {
            cols: &["id", "host", "ip", "node", "field", "size"],
            rows: c.nodes.len() * 2,
            cell: Box::new(move |r, col, out| {
                let node = &c.nodes[r / 2];
                match col {
                    0 => out.push_str(&node.id),
                    1 | 2 => out.push_str(&node.ip),
                    3 => out.push_str(&node.name),
                    4 => out.push_str(["host.name", "message"][r % 2]),
                    _ => n(out, 1024 * (r as u64 % 97 + 1)),
                }
            }),
        },
        "plugins" => Spec {
            cols: &["name", "component", "version"],
            rows: c.nodes.len() * 2,
            cell: Box::new(move |r, col, out| match col {
                0 => out.push_str(&c.nodes[r / 2].name),
                1 => out.push_str(["analysis-icu", "analysis-kuromoji"][r % 2]),
                _ => out.push_str(&c.nodes[r / 2].version),
            }),
        },
        "thread_pool" => Spec {
            cols: &["node_name", "name", "active", "queue", "rejected"],
            rows: c.nodes.len() * 3,
            cell: Box::new(move |r, col, out| {
                let h = mix(c.seed ^ ((r as u64 + 1) * 0x77));
                match col {
                    0 => out.push_str(&c.nodes[r / 3].name),
                    1 => out.push_str(["search", "write", "get"][r % 3]),
                    2 => n(out, h % 9),
                    3 => n(out, h % 4),
                    _ => n(out, h % 2),
                }
            }),
        },
        "master" => {
            let i = c.nodes.iter().position(|x| x.elected_master).unwrap_or(0);
            Spec {
                cols: &["id", "host", "ip", "node"],
                rows: 1,
                cell: Box::new(move |_, col, out| {
                    let node = &c.nodes[i];
                    match col {
                        0 => out.push_str(&node.id),
                        1 | 2 => out.push_str(&node.ip),
                        _ => out.push_str(&node.name),
                    }
                }),
            }
        }
        _ => return None,
    })
}

fn shard_tables(c: &Arc<Cluster>, api: &str, active_only: bool) -> Option<Spec> {
    let c = Arc::clone(c);
    // Copies that are assigned to a node.
    let assigned: Arc<Vec<u32>> = Arc::new(
        c.shards
            .iter()
            .enumerate()
            .filter(|(_, s)| s.node != NO_NODE && s.state != ShardState::Initializing)
            .map(|(i, _)| i as u32)
            .collect(),
    );
    // `_cat/recovery?active_only=true`: the copies that are being recovered right now, that is
    // the initializing ones and the targets of relocations (the default listing is all `done`).
    let active: Arc<Vec<u32>> = Arc::new(
        c.shards
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.node != NO_NODE
                    && matches!(s.state, ShardState::Initializing | ShardState::Relocating)
            })
            .map(|(i, _)| i as u32)
            .collect(),
    );
    Some(match api {
        "recovery" => Spec {
            cols: &[
                "index",
                "shard",
                "time",
                "type",
                "stage",
                "source_host",
                "source_node",
                "target_host",
                "target_node",
                "repository",
                "snapshot",
                "files",
                "files_recovered",
                "files_percent",
                "files_total",
                "bytes",
                "bytes_recovered",
                "bytes_percent",
                "bytes_total",
                "translog_ops",
                "translog_ops_recovered",
                "translog_ops_percent",
            ],
            rows: if active_only {
                active.len()
            } else {
                assigned.len()
            },
            cell: Box::new(move |r, col, out| {
                let s = &c.shards[if active_only { active[r] } else { assigned[r] } as usize];
                // A relocating copy recovers on its target node; everything else on its own node.
                let moving =
                    active_only && s.state == ShardState::Relocating && s.target != NO_NODE;
                let target = &c.nodes[if moving { s.target } else { s.node } as usize];
                let h = mix(c.seed ^ ((r as u64 + 1) * 0xA5));
                match col {
                    0 => out.push_str(&c.indices[s.index as usize].name),
                    1 => n(out, s.shard),
                    2 => out.push_str(&format!("{}ms", h % 5000)),
                    3 => out.push_str(if active_only {
                        "peer"
                    } else if s.primary {
                        "existing_store"
                    } else {
                        "peer"
                    }),
                    4 => out.push_str(if active_only { "index" } else { "done" }),
                    5 => out.push_str(if active_only {
                        "10.0.0.1"
                    } else if s.primary {
                        "n/a"
                    } else {
                        "10.0.0.1"
                    }),
                    6 => out.push_str(if moving {
                        &c.nodes[s.node as usize].name
                    } else if active_only || !s.primary {
                        "hot-0001"
                    } else {
                        "n/a"
                    }),
                    7 => out.push_str(&target.ip),
                    8 => out.push_str(&target.name),
                    9 | 10 => out.push_str("n/a"),
                    11 | 12 | 14 => n(out, 4 + h % 12),
                    13 | 17 | 21 => out.push_str(if active_only { "42.0%" } else { "100.0%" }),
                    15 | 16 | 18 => n(out, s.store),
                    _ => n(out, 0),
                }
            }),
        },
        "segments" => Spec {
            cols: &[
                "index",
                "shard",
                "prirep",
                "ip",
                "id",
                "segment",
                "generation",
                "docs.count",
                "docs.deleted",
                "size",
                "size.memory",
                "committed",
                "searchable",
                "version",
                "compound",
            ],
            rows: assigned.len(),
            cell: Box::new(move |r, col, out| {
                let s = &c.shards[assigned[r] as usize];
                let node = &c.nodes[s.node as usize];
                let h = mix(c.seed ^ ((r as u64 + 1) * 0x31));
                match col {
                    0 => out.push_str(&c.indices[s.index as usize].name),
                    1 => n(out, s.shard),
                    2 => out.push(if s.primary { 'p' } else { 'r' }),
                    3 => out.push_str(&node.ip),
                    4 => out.push_str(&node.id),
                    5 => out.push_str(&format!("_{:x}", h % 4096)),
                    6 => n(out, h % 4096),
                    7 => n(out, s.docs),
                    8 => n(out, s.docs / 50),
                    9 => n(out, s.store),
                    10 => n(out, 0),
                    11 | 12 => out.push_str("true"),
                    13 => out.push_str("9.11.1"),
                    _ => out.push_str("true"),
                }
            }),
        },
        _ => return None,
    })
}

fn misc_tables(c: &Arc<Cluster>, api: &str) -> Option<Spec> {
    let c = Arc::clone(c);
    let fixed = |cols: &'static [&'static str], rows: Vec<Vec<String>>| Spec {
        cols,
        rows: rows.len(),
        cell: Box::new(move |r, col, out| out.push_str(&rows[r][col])),
    };
    let strs = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<String>>();
    Some(match api {
        "aliases" => {
            let rows: Vec<Vec<String>> = c
                .indices
                .iter()
                .enumerate()
                .filter(|(i, _)| i % 50 == 0)
                .map(|(_, idx)| {
                    vec![
                        format!("{}-alias", idx.name),
                        idx.name.clone(),
                        "-".to_owned(),
                        "-".to_owned(),
                        "-".to_owned(),
                        "-".to_owned(),
                    ]
                })
                .collect();
            fixed(
                &[
                    "alias",
                    "index",
                    "filter",
                    "routing.index",
                    "routing.search",
                    "is_write_index",
                ],
                rows,
            )
        }
        "component_templates" => fixed(
            &[
                "name",
                "version",
                "alias_count",
                "mapping_count",
                "settings_count",
                "metadata_count",
                "included_in",
            ],
            vec![
                strs(&["logs-mappings", "13", "0", "4", "0", "2", "[logs]"]),
                strs(&["logs-settings", "13", "0", "0", "3", "2", "[logs]"]),
                strs(&["metrics-mappings", "13", "0", "6", "0", "2", "[metrics]"]),
            ],
        ),
        "count" => {
            let docs: u64 = c.indices.iter().map(|i| i.docs).sum();
            fixed(
                &["epoch", "timestamp", "count"],
                vec![vec![
                    (NOW_MS / 1000).to_string(),
                    "12:00:00".to_owned(),
                    docs.to_string(),
                ]],
            )
        }
        "health" => {
            let counts = c.counts();
            fixed(
                &[
                    "epoch",
                    "timestamp",
                    "cluster",
                    "status",
                    "node.total",
                    "node.data",
                    "shards",
                    "pri",
                    "relo",
                    "init",
                    "unassign",
                    "unassign.pri",
                    "pending_tasks",
                    "max_task_wait_time",
                    "active_shards_percent",
                ],
                vec![vec![
                    (NOW_MS / 1000).to_string(),
                    "12:00:00".to_owned(),
                    c.name.clone(),
                    c.status().as_str().to_owned(),
                    c.nodes.len().to_string(),
                    c.data_node_count().to_string(),
                    counts.active.to_string(),
                    counts.active_primary.to_string(),
                    counts.relocating.to_string(),
                    counts.initializing.to_string(),
                    counts.unassigned.to_string(),
                    counts.inactive_primary.to_string(),
                    "0".to_owned(),
                    "-".to_owned(),
                    "100.0%".to_owned(),
                ]],
            )
        }
        "pending_tasks" => fixed(
            &["insertOrder", "timeInQueue", "priority", "source"],
            vec![
                strs(&["1", "12ms", "HIGH", "put-mapping [logs-1]"]),
                strs(&["2", "3ms", "NORMAL", "update-settings [logs-2]"]),
            ],
        ),
        "repositories" => fixed(
            &["id", "type"],
            vec![strs(&["backups", "fs"]), strs(&["archive", "s3"])],
        ),
        "snapshots" => fixed(
            &[
                "id",
                "status",
                "start_epoch",
                "start_time",
                "end_epoch",
                "end_time",
                "duration",
                "indices",
                "successful_shards",
                "failed_shards",
                "total_shards",
            ],
            (0..3)
                .map(|i| {
                    let start = NOW_MS - (i + 1) * 86_400_000;
                    vec![
                        format!("snap-{i}"),
                        "SUCCESS".to_owned(),
                        (start / 1000).to_string(),
                        iso_millis(start)[11..19].to_owned(),
                        ((start + 60_000) / 1000).to_string(),
                        iso_millis(start + 60_000)[11..19].to_owned(),
                        "1m".to_owned(),
                        "12".to_owned(),
                        "24".to_owned(),
                        "0".to_owned(),
                        "24".to_owned(),
                    ]
                })
                .collect(),
        ),
        "tasks" => {
            let node = c.elected_master();
            let rows = (0..3)
                .map(|i| {
                    vec![
                        [
                            "indices:data/read/search",
                            "cluster:monitor/tasks/lists",
                            "indices:data/write/bulk",
                        ][i]
                            .to_owned(),
                        format!("{}:{}", node.id, 100 + i),
                        "-".to_owned(),
                        "transport".to_owned(),
                        (NOW_MS - 5000).to_string(),
                        "11:59:55".to_owned(),
                        (5_000_000_000u64 + i as u64).to_string(),
                        "5s".to_owned(),
                        node.id.clone(),
                        node.ip.clone(),
                        node.name.clone(),
                        node.version.clone(),
                        "-".to_owned(),
                    ]
                })
                .collect();
            fixed(
                &[
                    "action",
                    "task_id",
                    "parent_task_id",
                    "type",
                    "start_time",
                    "timestamp",
                    "running_time_ns",
                    "running_time",
                    "node_id",
                    "ip",
                    "node",
                    "version",
                    "x_opaque_id",
                ],
                rows,
            )
        }
        "templates" => fixed(
            &["name", "index_patterns", "order", "version", "composed_of"],
            vec![
                strs(&[
                    "logs",
                    "[logs-*]",
                    "100",
                    "3",
                    "[logs-mappings, logs-settings]",
                ]),
                strs(&["metrics", "[metrics-*]", "100", "2", "[metrics-mappings]"]),
                strs(&["legacy", "[old-*]", "0", "-", ""]),
            ],
        ),
        "transforms" => fixed(
            &[
                "id",
                "state",
                "checkpoint",
                "documents_processed",
                "checkpoint_progress",
                "last_search_time",
                "changes_last_detection_time",
            ],
            vec![
                strs(&[
                    "daily-rollup",
                    "started",
                    "42",
                    "1200000",
                    "-",
                    "2026-10-29T11:59:00.000Z",
                    "2026-10-29T11:59:00.000Z",
                ]),
                strs(&["latest-by-host", "stopped", "7", "5000", "-", "-", "-"]),
            ],
        ),
        _ => return None,
    })
}

fn spec(
    c: &Arc<Cluster>,
    api: &str,
    active_only: bool,
    plain_ms: bool,
    elapsed_ms: u64,
) -> Option<Spec> {
    // The recoveries in progress have their own, clock-driven model (relocation.rs).
    if api == "recovery" && active_only {
        return Some(super::relocation::active_recovery_spec(
            c, plain_ms, elapsed_ms,
        ));
    }
    node_tables(c, api)
        .or_else(|| shard_tables(c, api, active_only))
        .or_else(|| misc_tables(c, api))
}

fn push_json_str(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    for b in s.bytes() {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            0..=0x1f => out.extend_from_slice(format!("\\u{b:04x}").as_bytes()),
            _ => out.push(b),
        }
    }
    out.push(b'"');
}

fn render(spec: &Spec, h: Option<&str>, json: bool) -> Vec<u8> {
    let selected: Vec<usize> = match h.filter(|h| !h.is_empty()) {
        None => (0..spec.cols.len()).collect(),
        Some(h) => {
            let mut v = Vec::new();
            for token in h.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                for (i, name) in spec.cols.iter().enumerate() {
                    let hit = if token.contains('*') {
                        glob_match(token, name)
                    } else {
                        *name == token
                    };
                    if hit {
                        v.push(i);
                    }
                }
            }
            v
        }
    };
    let mut out = Vec::with_capacity(spec.rows * selected.len().max(1) * 16 + 64);
    let mut cell = String::new();
    if json {
        out.push(b'[');
    }
    for r in 0..spec.rows {
        if json {
            if r > 0 {
                out.push(b',');
            }
            out.push(b'{');
        }
        for (k, &col) in selected.iter().enumerate() {
            cell.clear();
            (spec.cell)(r, col, &mut cell);
            if json {
                if k > 0 {
                    out.push(b',');
                }
                push_json_str(&mut out, spec.cols[col]);
                out.push(b':');
                push_json_str(&mut out, &cell);
            } else {
                if k > 0 {
                    out.push(b' ');
                }
                out.extend_from_slice(cell.as_bytes());
            }
        }
        out.extend_from_slice(if json { b"}" } else { b"\n" });
    }
    if json {
        out.push(b']');
    }
    out
}

pub(super) async fn cat_other(
    State(st): Shared,
    Path(api): Path<String>,
    q: Params,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let json = match q.get("format").map(String::as_str) {
        Some("json") => true,
        None | Some("text") | Some("txt") => false,
        Some(other) => {
            return Err(ApiError::new(
                StatusCode::NOT_ACCEPTABLE,
                "illegal_argument_exception",
                format!("format [{other}] is not supported by the mock, use json or text"),
            ));
        }
    };
    let h = q.get("h").cloned();
    // Like ES: only `_cat/recovery` has `active_only`, any other API rejects it.
    let active_only = match q.get("active_only").map(String::as_str) {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => {
            return Err(ApiError::bad_request(format!(
                "Failed to parse value [{other}] as only [true] or [false] are allowed."
            )));
        }
    };
    if active_only && api != "recovery" {
        return Err(ApiError::bad_request(format!(
            "request [/_cat/{api}] contains unrecognized parameter: [active_only]"
        )));
    }
    let gzip = accepts_gzip(&headers);
    let plain_ms = q.get("time").is_some_and(|t| t == "ms");
    let elapsed_ms = st.relocation.elapsed_ms();
    let (body, gzipped) = blocking(move || -> Result<_, ApiError> {
        let c = st.snapshot();
        let spec = if api == "aliases" {
            Some(alias_spec(&st))
        } else {
            spec(&c, &api, active_only, plain_ms, elapsed_ms)
        }
        .map(|s| {
            if api == "recovery" && active_only {
                super::snapshots::with_restores(&st, s, plain_ms)
            } else {
                s
            }
        })
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "no handler found for uri [/_cat/{api}] and method [GET]"
            ))
        })?;
        Ok(maybe_gzip(render(&spec, h.as_deref(), json), gzip))
    })
    .await??;
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static(if json {
            "application/json"
        } else {
            "text/plain; charset=UTF-8"
        }),
    );
    if gzipped {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        resp.headers_mut()
            .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    Ok(resp)
}

/// Indices whose shards are made of many small segments with many deleted documents, so the
/// Force merge advisor recommends them: three in every thousand.
pub(super) fn fragmented(position: usize) -> bool {
    (11..=13).contains(&(position % 1000))
}

/// `GET _cat/segments/{indices}`: one row per segment of every assigned copy of the listed
/// indices (an exact name that does not exist is a 404). The fragmented indices have 14
/// segments per shard with a third of the documents deleted; the others one or two segments
/// with almost no deleted documents.
pub(super) async fn cat_segments(
    State(st): Shared,
    Path(pattern): Path<String>,
    q: Params,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let json = match q.get("format").map(String::as_str) {
        Some("json") => true,
        None | Some("text") | Some("txt") => false,
        Some(other) => {
            return Err(ApiError::new(
                StatusCode::NOT_ACCEPTABLE,
                "illegal_argument_exception",
                format!("format [{other}] is not supported by the mock, use json or text"),
            ));
        }
    };
    let unit = if q.get("bytes").is_some_and(|b| b == "b") {
        crate::cat::ByteUnit::B
    } else {
        crate::cat::ByteUnit::Human
    };
    let h = q.get("h").cloned();
    let gzip = accepts_gzip(&headers);
    let (body, gzipped) = blocking(move || -> Result<_, ApiError> {
        let c = st.snapshot();
        let mask =
            resolve_indices(&c, &pattern).map_err(|name| ApiError::index_not_found(&name))?;
        // (shard row, segment number, segments of the shard)
        let mut rows: Vec<(u32, u32, u32)> = Vec::new();
        for (p, s) in c.shards.iter().enumerate() {
            if s.node == NO_NODE || s.state == ShardState::Initializing || !mask[s.index as usize] {
                continue;
            }
            let count = if fragmented(s.index as usize) {
                14
            } else {
                1 + (mix(c.seed ^ p as u64) % 2) as u32
            };
            rows.extend((0..count).map(|k| (p as u32, k, count)));
        }
        let spec = Spec {
            cols: &[
                "index",
                "shard",
                "prirep",
                "ip",
                "id",
                "segment",
                "generation",
                "docs.count",
                "docs.deleted",
                "size",
                "size.memory",
                "committed",
                "searchable",
                "version",
                "compound",
            ],
            rows: rows.len(),
            cell: Box::new({
                let c = Arc::clone(&c);
                move |r, col, out| {
                    let (p, k, count) = rows[r];
                    let s = &c.shards[p as usize];
                    let node = &c.nodes[s.node as usize];
                    let frag = fragmented(s.index as usize);
                    let docs = s.docs / u64::from(count);
                    let deleted = if frag { docs / 3 } else { docs / 200 };
                    match col {
                        0 => out.push_str(&c.indices[s.index as usize].name),
                        1 => n(out, s.shard),
                        2 => out.push(if s.primary { 'p' } else { 'r' }),
                        3 => out.push_str(&node.ip),
                        4 => out.push_str(&node.id),
                        5 => out.push_str(&format!("_{:x}", k + 1)),
                        6 => n(out, k + 1),
                        7 => n(out, docs),
                        8 => n(out, deleted),
                        9 => {
                            let mut tmp = Vec::new();
                            crate::cat::push_size(&mut tmp, s.store / u64::from(count), unit);
                            out.push_str(&String::from_utf8_lossy(&tmp));
                        }
                        10 => n(out, 4096),
                        11 | 12 => out.push_str("true"),
                        13 => out.push_str("9.11.1"),
                        _ => out.push_str(if frag { "false" } else { "true" }),
                    }
                }
            }),
        };
        Ok(maybe_gzip(render(&spec, h.as_deref(), json), gzip))
    })
    .await??;
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static(if json {
            "application/json"
        } else {
            "text/plain; charset=UTF-8"
        }),
    );
    if gzipped {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        resp.headers_mut()
            .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    Ok(resp)
}

/// `_cat/aliases` from the alias store.
fn alias_spec(st: &AppState) -> Spec {
    let mut rows = st.aliases.cat_rows();
    if st.restrict.is_active() {
        rows.retain(|r| st.restrict.is_visible(&r[1]));
    }
    Spec {
        cols: &[
            "alias",
            "index",
            "filter",
            "routing.index",
            "routing.search",
            "is_write_index",
        ],
        rows: rows.len(),
        cell: Box::new(move |r, col, out| out.push_str(&rows[r][col])),
    }
}
