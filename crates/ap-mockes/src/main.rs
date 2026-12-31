use std::net::SocketAddr;
use std::time::Instant;

use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::relocation::{DesiredBalance, seed_planned, seed_relocations, settle};
use ap_mockes::server::{AppState, Credentials, Privileges, Style, app};
use clap::Parser;
use tracing_subscriber::EnvFilter;

/// Mock Elasticsearch over synthetic data, for performance tests and UI development.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:9200")]
    listen: SocketAddr,
    /// Number of generated indices.
    #[arg(long, default_value_t = 50_000)]
    indices: usize,

    /// Multiply the primary shard count of every non-system index (1 to 40 primaries each).
    #[arg(long, default_value_t = 1)]
    shard_factor: u16,
    /// Number of generated nodes.
    #[arg(long, default_value_t = 200, value_parser = clap::value_parser!(u64).range(1..))]
    nodes: u64,
    /// Seed of the generator; the same seed always yields the same cluster.
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Require HTTP basic auth with this user (needs --password).
    #[arg(long, requires = "password")]
    user: Option<String>,
    /// Password for --user.
    #[arg(long, requires = "user")]
    password: Option<String>,
    /// Elasticsearch version to report.
    #[arg(long, default_value = "8.15.0")]
    es_version: String,
    /// Have exactly this many shard relocations (the generated relocations and initializing copies
    /// settle first, so 0 leaves nothing being recovered):
    /// they stay RELOCATING and show up in `_cat/recovery?active_only=true` with progress that
    /// advances with the clock. Without the flag the generator's handful of relocations stay.
    #[arg(long)]
    relocating: Option<usize>,
    /// Report this many planned moves in `GET _internal/desired_balance`.
    #[arg(long, default_value_t = 0)]
    planned: usize,
    /// How `GET _internal/desired_balance` answers: available, not-found (404), forbidden (403),
    /// or bad-shape (200 with an unexpected body).
    #[arg(long, default_value = "available", value_parser = ["available", "not-found", "forbidden", "bad-shape"])]
    desired_balance: String,
    /// How `POST _security/user/_has_privileges` (the permission pre-check for editing cluster
    /// settings) answers: granted, denied, no-security (400, like a cluster without the API),
    /// not-found (404), or broken (500).
    #[arg(long, default_value = "granted", value_parser = ["granted", "denied", "no-security", "not-found", "broken"])]
    privileges: String,
    /// `PUT _cluster/settings` answers 403 for a body that sets a key containing this text
    /// (an account that may not change that setting).
    #[arg(long)]
    forbid_setting: Option<String>,
    /// Replace the default aliases (one on every 50th index) with about this many synthetic
    /// ones: names `a-00000`, ..., two indices per alias (the first the write index), some with
    /// filters, routing, or hidden.
    #[arg(long)]
    aliases: Option<usize>,
    /// Answer `GET _security/_authenticate` with 405, like a cluster whose access control is
    /// ReadonlyREST or a proxy and that has no `_security` API (everything else works).
    #[arg(long)]
    no_security_api: bool,
    /// Replace the snapshots of the repository `ap-fs` (default: 14) with this many synthetic ones.
    #[arg(long)]
    snapshots: Option<usize>,
    /// Number of indices that have an ILM policy (spread evenly over the indices, some in every
    /// phase, one in thirteen with a failed step). Default 120.
    #[arg(long)]
    ilm_managed: Option<usize>,
    /// Make the phase of the synthetic managed indices follow their age (the latest phase of the
    /// policy whose `min_age` has passed, never `delete`), and give every fifth one a lifecycle
    /// date after its creation (rolled over). Without it the phase is picked from the policy.
    #[arg(long)]
    ilm_by_age: bool,
    /// After `POST _ilm/stop` the mode stays `STOPPING` for this many milliseconds, then
    /// `STOPPED` (0: stopped at once).
    #[arg(long, default_value_t = 0)]
    ilm_stop_delay_ms: u64,
    /// The account holds NO cluster privilege: every cluster-level API (`GET /`, `_cluster/*`,
    /// `_nodes*`, `_cat/*`, `_ilm`, templates, `_snapshot`, ...) is refused, index APIs follow
    /// --visible-prefixes. `GET _security/_authenticate` and `_has_privileges` still work.
    #[arg(long, conflicts_with = "grant_cluster")]
    restrict_cluster: bool,
    /// The account holds exactly these cluster privileges (comma list, for example
    /// `monitor,manage_ilm`); implies a restricted account. `manage` and `all` give everything
    /// but the security privileges, `manage_ilm` gives `read_ilm`, `create_snapshot` gives
    /// `monitor_snapshot`.
    #[arg(long, value_name = "CSV")]
    grant_cluster: Option<String>,
    /// The account sees only the indices whose name starts with one of these prefixes (comma
    /// list, for example `apda-a-,apda-b-`): lists and wildcards cover them only, an explicit
    /// other name is refused with 403.
    #[arg(long, value_name = "CSV")]
    visible_prefixes: Option<String>,
    /// How a refused action is answered: `native` (403 `security_exception`), `ror159`
    /// (ReadonlyREST 1.59: 401 `forbidden_response`, `GET /` stays allowed, no `_security` API), or
    /// `ror172` (ReadonlyREST 1.72: 403 `forbidden_response`, otherwise like `ror159`).
    #[arg(long, default_value = "native", value_parser = ["native", "ror159", "ror172"])]
    restrict_style: String,
    /// Refuses every request whose path contains one of these texts (comma list, for example
    /// `/_cat/nodes,/_cluster/health`) the way ReadonlyREST refuses an action no rule allows:
    /// 401 `forbidden_response` (403 with `--restrict-style ror172`), while the credentials stay
    /// valid and everything else works.
    #[arg(long, value_name = "CSV")]
    refuse_paths: Option<String>,
    /// A deliberately unhealthy cluster for the Health check: status red with a few hundred
    /// unassigned shards, `cluster.routing.allocation.enable: none`, a node over the flood-stage
    /// watermark, heap above 90 % on a few nodes, a trial license that ends in five days, an SLM
    /// policy whose last run failed, an even number of master-eligible nodes, a long master
    /// queue, and rejections, tripped breakers, and open file descriptors near the limit.
    #[arg(long)]
    broken: bool,
    /// Answer EVERY request with a failure that a healthy mock never shows, as a proxy or a sick
    /// Elasticsearch would (for trying the connection doctor): 503-html, 502-empty, 504-text,
    /// redirect, html-200, 401-html, 403-html, master-not-discovered, not-recovered, no-master,
    /// rejected-429, or no-shard. Unset (the default), the mock is unchanged.
    #[arg(long, value_parser = ap_mockes::server::Front::NAMES)]
    front: Option<String>,
    /// An all-green cluster: every shard started (nothing unassigned, relocating, or
    /// initializing), status green. Contradicts --broken. With --relocating N the N moves
    /// start after the cluster is made green, so only they are in flight.
    #[arg(long, conflicts_with = "broken")]
    healthy: bool,
    /// Give the nodes mixed versions (8.14.2, 8.15.1) and three address ranges (10.0.x.y,
    /// 10.1.x.y, 172.16.x.y), for tests that filter the Nodes table by them.
    #[arg(long)]
    mixed_nodes: bool,
}

fn csv(list: &str) -> Vec<&str> {
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stdout)
        .init();

    let started = Instant::now();
    let opts = GenOptions {
        indices: args.indices,
        nodes: args.nodes as usize,
        seed: args.seed,
        es_version: args.es_version.clone(),
        shard_factor: args.shard_factor,
    };
    let relocating = args.relocating;
    let broken = args.broken;
    let healthy = args.healthy;
    let mixed_nodes = args.mixed_nodes;
    let cluster = tokio::task::spawn_blocking(move || {
        let mut cluster = generate(&opts);
        if mixed_nodes {
            cluster.mix_nodes();
        }
        ap_mockes::dated::add_dated_streams(&mut cluster, broken);
        if healthy {
            cluster.make_healthy();
        }
        if let Some(n) = relocating {
            settle(&mut cluster);
            seed_relocations(&mut cluster, n);
        }
        cluster
    })
    .await
    .expect("generator panicked");
    let counts = cluster.counts();
    tracing::info!(
        startup_ms = started.elapsed().as_millis() as u64,
        nodes = cluster.nodes.len(),
        indices = cluster.indices.len(),
        shards = cluster.shards.len(),
        unassigned = counts.unassigned,
        approx_dataset_mb = cluster.approx_bytes() / (1 << 20),
        status = cluster.status().as_str(),
        "dataset generated"
    );

    let credentials = args
        .user
        .zip(args.password)
        .map(|(user, password)| Credentials { user, password });
    tracing::info!(
        auth = credentials.is_some(),
        "listening on http://{}",
        args.listen
    );
    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    let planned = seed_planned(&cluster, args.planned);
    let state = AppState::new(cluster, credentials);
    if let Some(n) = args.aliases {
        state.aliases().seed_synthetic(&state.snapshot(), n);
    }
    if let Some(n) = args.ilm_managed {
        state.ilm().set_managed(n);
    }
    state.ilm().set_by_age(args.ilm_by_age);
    state.ilm().set_stop_delay_ms(args.ilm_stop_delay_ms);
    if let Some(n) = args.snapshots {
        state.snapshots().seed_many(&state.snapshot(), n);
    }
    if args.no_security_api {
        state.faults().set_security_disabled(true);
    }
    state.relocation().set_planned(planned);
    state
        .relocation()
        .set_desired_balance(match args.desired_balance.as_str() {
            "not-found" => DesiredBalance::NotFound,
            "forbidden" => DesiredBalance::Forbidden,
            "bad-shape" => DesiredBalance::BadShape,
            _ => DesiredBalance::Available,
        });
    state
        .security()
        .set_privileges(match args.privileges.as_str() {
            "denied" => Privileges::Denied,
            "no-security" => Privileges::NoSecurity,
            "not-found" => Privileges::NotFound,
            "broken" => Privileges::Broken,
            _ => Privileges::Granted,
        });
    state
        .security()
        .refuse_setting_containing(args.forbid_setting.as_deref());
    // Last, so the seeding above sees the whole cluster.
    if args.restrict_cluster {
        state.restrict().restrict_all_cluster();
    }
    if let Some(list) = &args.grant_cluster {
        state.restrict().set_cluster_privileges(Some(&csv(list)));
    }
    if let Some(list) = &args.visible_prefixes {
        state.restrict().set_visible_prefixes(Some(&csv(list)));
    }
    state
        .restrict()
        .set_style(match args.restrict_style.as_str() {
            "ror159" => Style::Ror159,
            "ror172" => Style::Ror172,
            _ => Style::Native,
        });
    if let Some(list) = &args.refuse_paths {
        state.faults().refuse_paths_containing_with_401(Some(list));
        state
            .faults()
            .set_refusals_as_403(args.restrict_style == "ror172");
    }
    if let Some(name) = &args.front {
        state
            .faults()
            .set_front(ap_mockes::server::Front::parse(name));
    }
    if args.broken {
        state.set_broken();
    }
    axum::serve(listener, app(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}
