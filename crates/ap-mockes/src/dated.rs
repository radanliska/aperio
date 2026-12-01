//! Data streams whose names carry a date, for the "Dated data stream names" health check: a
//! client that creates one stream per day.
//!
//! The mock derives its data streams from backing index names (`.ds-<stream>-<yyyy.mm.dd>-
//! <generation>`, see `server::datastreams`), so adding the streams means adding their backing
//! indices, with shards, sizes, and creation dates that agree with the names. The dates follow the
//! real clock (the rest of the mock lives at a fixed "now"), because the check counts the streams
//! created in the last 7 and 30 days against the clock of the application.
//!
//! * `logs-dated-<yyyy.MM.dd>`: 30 daily streams, a lifecycle with a 30 day retention (the
//!   lifecycle never deletes the streams: the group grows without limit).
//! * `multi-dated-<yyyy.MM.dd>`: 6 daily streams of 5 backing indices each (generations 1 to 5, two
//!   hours apart), a lifecycle with a 30 day retention: part 2 of the forecast is not zero.
//! * `metrics-dated-<yyyy-MM-dd>`: 8 daily streams, nothing deletes them.
//! * `traces-dated-<yyyyMMdd>`: 12 daily streams under an ILM policy that deletes after 30 days
//!   (ILM deletes whole streams: a steady state).
//! * `backfill-dated-<yyyyMMdd>`: 6 streams of earlier days created within the last half hour,
//!   nothing deletes them: too little history to forecast.
//! * `quiet-dated-<yyyyMMdd>`: 7 daily streams whose newest was created 10 days ago, nothing deletes
//!   them: no longer growing, but not resolved yet.
//! * `resolved-dated-<yyyy.MM.dd>`: 10 daily streams created 40 to 49 days ago, nothing deletes
//!   them: a resolved group, only left to clean up.
//! * `legacy-dated-<yyyy.MM.dd>`: 6 daily streams created 60 to 65 days ago (also resolved), for
//!   the ignore rules (`legacy-dated-`).
//! * with `--broken`, `audit-dated-<yyyy.MM.dd>`: 90 daily streams, nothing deletes them.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::generator::{
    Candidates, Cluster, DAY_MS, Fault, Index, NO_NODE, Placer, Rng, TIER_ANY, build_shards,
    date_dots, mix,
};

/// How the demo streams are retained; `server::datastreams` maps it to its own retention type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoRetention {
    /// The data stream lifecycle with `data_retention: 30d`.
    Lifecycle30d,
    /// Neither a lifecycle nor a policy.
    Nothing,
    /// The ILM policy `ap-delete-after-30d`.
    Ilm30d,
}

/// The retention of a demo stream, `None` for any other stream.
pub fn demo_retention(stream: &str) -> Option<DemoRetention> {
    if stream.starts_with("logs-dated-") || stream.starts_with("multi-dated-") {
        Some(DemoRetention::Lifecycle30d)
    } else if stream.starts_with("metrics-dated-")
        || stream.starts_with("audit-dated-")
        || stream.starts_with("backfill-dated-")
        || stream.starts_with("quiet-dated-")
        || stream.starts_with("resolved-dated-")
        || stream.starts_with("legacy-dated-")
    {
        Some(DemoRetention::Nothing)
    } else if stream.starts_with("traces-dated-") {
        Some(DemoRetention::Ilm30d)
    } else {
        None
    }
}

fn wall_clock_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// One daily or back-filled stream to add.
struct Plan {
    stream: String,
    generation: u64,
    created_ms: i64,
    pri: u16,
    rep: u8,
    docs_base: u64,
}

fn plans(now: i64, broken: bool) -> Vec<Plan> {
    let day_of = |ms: i64| ms.div_euclid(DAY_MS);
    let mut out = Vec::new();
    // 30 daily streams, the newest created half a day ago.
    for k in 0..30 {
        let created = now - k * DAY_MS - DAY_MS / 2;
        out.push(Plan {
            generation: 1,
            stream: format!("logs-dated-{}", date_dots(day_of(created))),
            created_ms: created,
            pri: 2,
            rep: 1,
            docs_base: 2_000_000,
        });
    }
    // 6 daily streams of 5 backing indices, created 1.5 to 6.5 days ago.
    for k in 0..6 {
        let created = now - (k + 1) * DAY_MS - DAY_MS / 2;
        for generation in 1..=5u64 {
            out.push(Plan {
                generation,
                stream: format!("multi-dated-{}", date_dots(day_of(created))),
                created_ms: created + (generation as i64 - 1) * 2 * 3_600_000,
                pri: 1,
                rep: 1,
                docs_base: 300_000,
            });
        }
    }
    // 8 daily streams without retention.
    for k in 0..8 {
        let created = now - k * DAY_MS - DAY_MS / 3;
        out.push(Plan {
            generation: 1,
            stream: format!(
                "metrics-dated-{}",
                date_dots(day_of(created)).replace('.', "-")
            ),
            created_ms: created,
            pri: 1,
            rep: 1,
            docs_base: 400_000,
        });
    }
    // 12 daily streams under ILM.
    for k in 0..12 {
        let created = now - k * DAY_MS - DAY_MS / 5;
        out.push(Plan {
            generation: 1,
            stream: format!(
                "traces-dated-{}",
                date_dots(day_of(created)).replace('.', "")
            ),
            created_ms: created,
            pri: 1,
            rep: 1,
            docs_base: 150_000,
        });
    }
    // A back-fill of six older days, all created in the last half hour.
    for k in 0..6 {
        let named = now - (k + 3) * DAY_MS;
        out.push(Plan {
            generation: 1,
            stream: format!(
                "backfill-dated-{}",
                date_dots(day_of(named)).replace('.', "")
            ),
            created_ms: now - (k + 1) * 4 * 60_000,
            pri: 1,
            rep: 1,
            docs_base: 150_000,
        });
    }
    // Groups that stopped growing: 10 days ago, 40 days ago, 60 days ago.
    for (name, count, newest_days, compact) in [
        ("quiet-dated-", 7, 10, true),
        ("resolved-dated-", 10, 40, false),
        ("legacy-dated-", 6, 60, false),
    ] {
        for k in 0..count {
            let created = now - (newest_days + k) * DAY_MS - DAY_MS / 3;
            let day = date_dots(day_of(created));
            out.push(Plan {
                generation: 1,
                stream: format!(
                    "{name}{}",
                    if compact { day.replace('.', "") } else { day }
                ),
                created_ms: created,
                pri: 1,
                rep: 1,
                docs_base: 200_000,
            });
        }
    }
    if broken {
        for k in 0..90 {
            let created = now - k * DAY_MS - DAY_MS / 4;
            out.push(Plan {
                generation: 1,
                stream: format!("audit-dated-{}", date_dots(day_of(created))),
                created_ms: created,
                pri: 3,
                rep: 1,
                docs_base: 600_000,
            });
        }
    }
    out
}

/// Adds the demo data streams (see the module comment) to the cluster, each with its backing
/// indices placed on the current nodes.
pub fn add_dated_streams(cluster: &mut Cluster, broken: bool) {
    let cand = Candidates::new(&cluster.nodes);
    let mut placer = Placer::new(&cand, cluster.nodes.len());
    for s in &cluster.shards {
        for n in [s.node, s.target] {
            if n != NO_NODE {
                placer.loads[n as usize] += 1;
            }
        }
    }
    let mut fresh = Vec::new();
    let mut added = Vec::new();
    for plan in plans(wall_clock_ms(), broken) {
        let id = (cluster.indices.len() + added.len()) as u32;
        let name = format!(
            ".ds-{}-{}-{:06}",
            plan.stream,
            date_dots(plan.created_ms.div_euclid(DAY_MS)),
            plan.generation
        );
        let seed = mix(cluster.seed ^ u64::from(id) ^ 0xDA7E_D000);
        let idx = Index {
            name,
            uuid: u128::from(seed) << 64 | u128::from(mix(seed)),
            closed: false,
            pri: plan.pri,
            rep: plan.rep,
            tier: TIER_ANY,
            created_ms: plan.created_ms,
            docs_base: plan.docs_base,
            bytes_per_doc: 600,
            health: None,
            docs: 0,
            store: 0,
            pri_store: 0,
        };
        let mut rng = Rng::new(seed);
        build_shards(&idx, id, &Fault::None, &mut placer, &mut rng, &mut fresh);
        added.push(idx);
    }
    cluster.indices.append(&mut added);
    cluster.shards.append(&mut fresh);
    cluster.refresh_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::{GenOptions, generate, split_backing_name};

    fn small() -> Cluster {
        generate(&GenOptions {
            indices: 200,
            nodes: 6,
            seed: 7,
            es_version: "8.15.0".to_owned(),
        })
    }

    #[test]
    fn the_groups_are_added_with_consistent_names_and_dates() {
        let mut c = small();
        let before = c.indices.len();
        add_dated_streams(&mut c, false);
        assert_eq!(c.indices.len(), before + 30 + 30 + 8 + 12 + 6 + 7 + 10 + 6);
        let mut streams = std::collections::BTreeSet::new();
        for idx in &c.indices[before..] {
            let (stream, generation) = split_backing_name(&idx.name).expect(&idx.name);
            assert!((1..=5).contains(&generation));
            assert!(demo_retention(stream).is_some());
            assert!(idx.store > 0 && idx.docs > 0);
            // The date in the backing index name is the creation day.
            assert!(
                idx.name.contains(&format!(
                    "-{}-0000",
                    date_dots(idx.created_ms.div_euclid(DAY_MS))
                )),
                "{}",
                idx.name
            );
            streams.insert(stream.to_owned());
        }
        assert_eq!(streams.len(), 62 + 7 + 10 + 6);
        // Shards are appended in index order.
        assert!(c.shards.windows(2).all(|w| w[0].index <= w[1].index));
    }

    #[test]
    fn broken_adds_a_larger_group() {
        let mut c = small();
        let before = c.indices.len();
        add_dated_streams(&mut c, true);
        let audit = c.indices[before..]
            .iter()
            .filter(|i| i.name.starts_with(".ds-audit-dated-"))
            .count();
        assert_eq!(audit, 90);
    }
}
