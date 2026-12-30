//! Load test driver for `ap-server`: starts the synthetic cluster (`ap-mockes`) and the server on
//! local ports, runs N virtual users against the server for a fixed time, and prints latency per
//! endpoint, errors, event stream health, the load on both processes, and how many requests
//! reached the mock. Method and results: `docs/PERFORMANCE.md`; the usual way to run it is
//! `scripts/loadtest.sh`.

mod procs;
mod rng;
mod sse;
mod stats;
mod user;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::{Parser, ValueEnum};
use serde_json::{Value, json};

use crate::stats::UserOut;
use crate::user::{Cfg, User};

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Mode {
    /// `--auth none`: no application login, the cluster has `auth = "none"`.
    None,
    /// `--dev-auth`: every user signs in, the cluster is in mode `login`.
    Login,
    /// `--dev-auth` with two clusters: `big` in mode `login` (70% of the users) and `open` in
    /// mode `none` (30%), both on the same mock.
    Mix,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::None => "none",
            Mode::Login => "login",
            Mode::Mix => "mix",
        }
    }
}

#[derive(Parser)]
#[command(about = "Load test of ap-server with virtual users against ap-mockes")]
struct Args {
    #[arg(long, value_enum, default_value = "none")]
    mode: Mode,
    /// Number of virtual users.
    #[arg(long, default_value_t = 100)]
    users: usize,
    /// Seconds of ramp-up: the users start evenly spread over it (0: all at once).
    #[arg(long, default_value_t = 20)]
    ramp: u64,
    /// Seconds of steady state after the ramp-up; the tables describe this window.
    #[arg(long, default_value_t = 120)]
    duration: u64,
    /// Seconds to wait after the users left, then measure the memory of the server again.
    #[arg(long, default_value_t = 0)]
    cooldown: u64,
    /// Only these screens (comma separated; default all): indices, overview, grid, nodes, detail,
    /// node-detail, cat, ilm, misc, planned. For finding what a screen costs on its own.
    #[arg(long, value_delimiter = ',')]
    screens: Vec<String>,
    /// Think time between two actions of a user, in milliseconds: minimum and maximum.
    #[arg(long, default_value_t = 1000)]
    think_min_ms: u64,
    #[arg(long, default_value_t = 4000)]
    think_max_ms: u64,
    /// Seconds between the refresh polls of one user (the UI's refresh interval).
    #[arg(long, default_value_t = 10)]
    poll_secs: u64,
    /// Changes (index setting, bulk operation, allocation, replicas, shard move) per user and
    /// hour; 0 for none.
    #[arg(long, default_value_t = 6.0)]
    mutations_per_hour: f64,
    /// All users sign in as one account (`elastic`; the mock then requires it): one shared
    /// snapshot instead of one per user. Not for `--mode none` or `mix`.
    #[arg(long)]
    shared_account: bool,
    /// `[ui] public_cluster_list` of the server.
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    public_cluster_list: bool,
    /// Timeout of one request, in seconds.
    #[arg(long, default_value_t = 60)]
    request_timeout: u64,
    #[arg(long, default_value_t = 50_000)]
    indices: usize,
    #[arg(long, default_value_t = 200)]
    nodes: u64,
    /// Ports to use (9900-9999 by agreement).
    #[arg(long, default_value_t = 9900)]
    mock_port: u16,
    #[arg(long, default_value_t = 9901)]
    server_port: u16,
    /// Release binaries; the default is next to this one.
    #[arg(long)]
    mock_bin: Option<PathBuf>,
    #[arg(long)]
    server_bin: Option<PathBuf>,
    /// Extra arguments for ap-server, for example `--debug`.
    #[arg(long, num_args = 1.., allow_hyphen_values = true)]
    server_arg: Vec<String>,
    /// Scratch directory for the config and the logs of both processes.
    #[arg(long)]
    workdir: Option<PathBuf>,
    /// Name of the run in the result line.
    #[arg(long, default_value = "run")]
    label: String,
    /// Write the numbers as JSON to this file.
    #[arg(long)]
    json: Option<PathBuf>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Count a 404 of a read that could legitimately be one as a failure too (to find reads that
    /// never work).
    #[arg(long)]
    strict: bool,
}

const SESSION_KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

fn sibling(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

fn config_text(args: &Args) -> String {
    let mock = format!("http://127.0.0.1:{}", args.mock_port);
    let auth = if args.mode == Mode::None {
        "none"
    } else {
        "login"
    };
    let mut text = format!(
        "[server]\nlisten = \"127.0.0.1:{}\"\n\n[[clusters]]\nid = \"big\"\nname = \"Big\"\nurl = \"{mock}\"\nauth = \"{auth}\"\n",
        args.server_port
    );
    if args.mode == Mode::Mix {
        text += &format!(
            "\n[[clusters]]\nid = \"open\"\nname = \"Open\"\nurl = \"{mock}\"\nauth = \"none\"\n"
        );
    }
    text
}

fn server_args(args: &Args, config: &std::path::Path) -> Vec<String> {
    let mut v = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--listen".to_owned(),
        format!("127.0.0.1:{}", args.server_port),
        "--ui-public-cluster-list".to_owned(),
        args.public_cluster_list.to_string(),
    ];
    if args.mode == Mode::None {
        v.extend(["--auth".to_owned(), "none".to_owned()]);
    } else {
        v.extend(["--dev-auth".to_owned(), "--insecure-cookies".to_owned()]);
    }
    v.extend(args.server_arg.iter().cloned());
    v
}

struct MockStats {
    requests: u64,
    writes: u64,
    max_in_flight: u64,
}

async fn mock_stats(
    client: &reqwest::Client,
    port: u16,
    shared: bool,
    reset: bool,
) -> Option<MockStats> {
    let url = format!(
        "http://127.0.0.1:{port}/_ap_mock/stats{}",
        if reset { "?reset=true" } else { "" }
    );
    let mut rb = client.get(url);
    if shared {
        rb = rb.basic_auth("elastic", Some("changeme"));
    }
    let v: Value = rb.send().await.ok()?.json_body().await?;
    Some(MockStats {
        requests: v["requests"].as_u64()?,
        writes: v["writes"].as_u64()?,
        max_in_flight: v["max_in_flight"].as_u64()?,
    })
}

trait JsonBody {
    async fn json_body(self) -> Option<Value>;
}

impl JsonBody for reqwest::Response {
    async fn json_body(self) -> Option<Value> {
        serde_json::from_slice(&self.bytes().await.ok()?).ok()
    }
}

fn count_log_lines(path: &std::path::Path) -> (usize, Vec<String>) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let bad: Vec<String> = text
        .lines()
        .filter(|l| l.contains(" WARN ") || l.contains(" ERROR ") || l.contains("panicked"))
        .map(|l| l.chars().take(220).collect())
        .collect();
    (text.lines().count(), bad)
}

fn fmt_ms(us: u32) -> String {
    format!("{:.1}", stats::ms(us))
}

#[tokio::main]
async fn main() {
    // The workspace builds reqwest with rustls and no crypto provider (ap-es installs its own);
    // when this tool is built together with it, a client cannot be created without one. The
    // test only talks plain http, so the provider is never used.
    // The ring provider is deprecated only because it has no post-quantum key exchange; switching to aws-lc-rs would add a C build.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let args = Args::parse();
    if let Err(e) = run(args).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run(args: Args) -> Result<(), String> {
    if args.shared_account && args.mode != Mode::Login {
        return Err("--shared-account needs --mode login".into());
    }
    let mock_bin = args
        .mock_bin
        .clone()
        .unwrap_or_else(|| sibling("ap-mockes"));
    let server_bin = args
        .server_bin
        .clone()
        .unwrap_or_else(|| sibling("ap-server"));
    let workdir = args.workdir.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("ap-loadtest-{}", std::process::id()))
    });
    std::fs::create_dir_all(&workdir).map_err(|e| format!("{}: {e}", workdir.display()))?;
    let config = workdir.join("aperio.toml");
    std::fs::write(&config, config_text(&args)).map_err(|e| e.to_string())?;

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    // The mock: without a user it accepts any credentials (a cluster in mode `none`, and a
    // separate account per user); with --shared-account it requires elastic/changeme.
    let mut mock_args = vec![
        "--listen".to_owned(),
        format!("127.0.0.1:{}", args.mock_port),
        "--indices".to_owned(),
        args.indices.to_string(),
        "--nodes".to_owned(),
        args.nodes.to_string(),
    ];
    if args.shared_account {
        mock_args.extend(["--user", "elastic", "--password", "changeme"].map(str::to_owned));
    }
    let started = Instant::now();
    let mut mock = procs::spawn(
        &mock_bin,
        &mock_args,
        &[("RUST_LOG", "warn")],
        &workdir.join("mock.log"),
    )?;
    let mock_url = format!("http://127.0.0.1:{}/_ap_mock/stats", args.mock_port);
    // The stats route needs the credentials when the mock has them; `/_ap_mock/status/200`
    // would too, so wait on the stats route with the right header.
    let wait = async {
        let start = Instant::now();
        loop {
            let mut rb = http.get(&mock_url);
            if args.shared_account {
                rb = rb.basic_auth("elastic", Some("changeme"));
            }
            if rb.send().await.is_ok_and(|r| r.status().is_success()) {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(180) {
                return Err("the mock did not start".to_owned());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    wait.await?;
    eprintln!(
        "mock up on {} after {:.1} s",
        args.mock_port,
        started.elapsed().as_secs_f64()
    );

    let mut server = procs::spawn(
        &server_bin,
        &server_args(&args, &config),
        &[
            ("APERIO_SESSION_KEY", SESSION_KEY),
            ("RUST_LOG", "info,tower_http=warn"),
        ],
        &workdir.join("server.log"),
    )?;
    let base = format!("http://127.0.0.1:{}", args.server_port);
    procs::wait_ready(&http, &format!("{base}/healthz"), Duration::from_secs(30)).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let server_idle = procs::sample_once(server.pid).await;
    let mock_idle = procs::sample_once(mock.pid).await;
    let mock0 = mock_stats(&http, args.mock_port, args.shared_account, true).await;
    eprintln!(
        "server up on {}: {:.1} MB idle; starting {} users ({}), ramp {} s, steady {} s",
        args.server_port,
        server_idle.rss_kb as f64 / 1024.0,
        args.users,
        args.mode.name(),
        args.ramp,
        args.duration
    );

    let t0 = Instant::now();
    let end = t0 + Duration::from_secs(args.ramp + args.duration);
    let clusters = if args.mode == Mode::Mix {
        vec![("big".to_owned(), 70), ("open".to_owned(), 30)]
    } else {
        vec![("big".to_owned(), 1)]
    };
    let screens = user::pick_screens(&args.screens)?;
    let cfg = Arc::new(Cfg {
        base: base.clone(),
        login: args.mode != Mode::None,
        shared_account: args
            .shared_account
            .then(|| ("elastic".to_owned(), "changeme".to_owned())),
        clusters,
        screens,
        think_ms: (args.think_min_ms, args.think_max_ms.max(args.think_min_ms)),
        poll: Duration::from_secs(args.poll_secs.max(1)),
        mutations_per_hour: args.mutations_per_hour,
        timeout: Duration::from_secs(args.request_timeout),
        t0,
        end,
        seed: args.seed,
        strict: args.strict,
    });

    let stop = Arc::new(AtomicBool::new(false));
    let srv_sampler = tokio::spawn(procs::sample_loop(server.pid, t0, Arc::clone(&stop)));
    let mock_sampler = tokio::spawn(procs::sample_loop(mock.pid, t0, Arc::clone(&stop)));

    let mut handles = Vec::new();
    for id in 0..args.users {
        let delay = if args.users > 1 && args.ramp > 0 {
            Duration::from_secs_f64(args.ramp as f64 * id as f64 / args.users as f64)
        } else {
            Duration::ZERO
        };
        let user = User::new(id, Arc::clone(&cfg));
        handles.push(tokio::spawn(user.run(delay)));
    }
    // Restart the mock's concurrency maximum when the steady window begins.
    let mock_port = args.mock_port;
    let shared = args.shared_account;
    let client2 = http.clone();
    let steady_mark = tokio::spawn(async move {
        tokio::time::sleep_until((t0 + Duration::from_secs(args.ramp)).into()).await;
        mock_stats(&client2, mock_port, shared, true).await
    });

    let mut users: Vec<UserOut> = Vec::new();
    for h in handles {
        users.push(h.await.map_err(|e| format!("a user task failed: {e}"))?);
    }
    let mock_steady0 = steady_mark.await.ok().flatten();
    let mock1 = mock_stats(&http, args.mock_port, args.shared_account, false).await;
    let wall = t0.elapsed();

    if args.cooldown > 0 {
        tokio::time::sleep(Duration::from_secs(args.cooldown)).await;
    }
    let server_after = procs::sample_once(server.pid).await;
    stop.store(true, Ordering::Relaxed);
    let server_samples = srv_sampler.await.unwrap_or_default();
    let mock_samples = mock_sampler.await.unwrap_or_default();
    let _ = server.child.start_kill();
    let _ = mock.child.start_kill();
    let _ = server.child.wait().await;
    let _ = mock.child.wait().await;

    report(
        &args,
        &users,
        &Resources {
            server_idle,
            mock_idle,
            server_after,
            server_samples,
            mock_samples,
            mock0,
            mock_steady0,
            mock1,
            wall,
        },
        &workdir,
    );
    Ok(())
}

struct Resources {
    server_idle: procs::ProcSample,
    mock_idle: procs::ProcSample,
    server_after: procs::ProcSample,
    server_samples: Vec<procs::ProcSample>,
    mock_samples: Vec<procs::ProcSample>,
    mock0: Option<MockStats>,
    mock_steady0: Option<MockStats>,
    mock1: Option<MockStats>,
    wall: Duration,
}

fn report(args: &Args, users: &[UserOut], res: &Resources, workdir: &std::path::Path) {
    let ramp_ms = (args.ramp * 1000) as u32;
    let steady_s = args.duration as f64;
    println!(
        "\n## {} (mode {}, {} users)\n",
        args.label,
        args.mode.name(),
        args.users
    );
    println!(
        "ramp {} s, steady {} s, think {}-{} ms, poll {} s, {:.1} changes per user and hour, {}, public cluster list {}, screens: {}\n",
        args.ramp,
        args.duration,
        args.think_min_ms,
        args.think_max_ms,
        args.poll_secs,
        args.mutations_per_hour,
        if args.shared_account {
            "one shared account"
        } else {
            "one account per user"
        },
        args.public_cluster_list,
        if args.screens.is_empty() {
            "all".to_owned()
        } else {
            args.screens.join(", ")
        },
    );

    println!("### Latency per endpoint, steady window\n");
    let rows = stats::rows(users, ramp_ms);
    stats::print_rows(&rows, steady_s);
    let (n, p50, p95, p99) = stats::overall(users, ramp_ms);
    println!(
        "\nAll endpoints together: {n} requests, {:.1} req/s, p50 {} ms, p95 {} ms, p99 {} ms.\n",
        n as f64 / steady_s,
        fmt_ms(p50),
        fmt_ms(p95),
        fmt_ms(p99),
    );

    let (ok, bad) = stats::status_counts(users, 0);
    let fmt_map = |m: &std::collections::BTreeMap<u16, usize>| {
        m.iter()
            .map(|(s, c)| {
                format!(
                    "{}: {c}",
                    if *s == 0 {
                        "transport".to_owned()
                    } else {
                        s.to_string()
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!("### Statuses, whole run\n");
    println!("- expected: {}", fmt_map(&ok));
    println!(
        "- unexpected: {}",
        if bad.is_empty() {
            "none".to_owned()
        } else {
            fmt_map(&bad)
        }
    );
    for ((label, status), count) in stats::failures(users) {
        println!("  - {label} answered {status} {count} times");
    }
    let mut transport = std::collections::BTreeMap::<&str, u32>::new();
    for u in users {
        for (k, v) in &u.transport_errors {
            *transport.entry(k.as_str()).or_insert(0) += v;
        }
    }
    if !transport.is_empty() {
        println!("- transport errors: {transport:?}");
    }
    let total_failed: usize = bad.values().sum();
    println!();

    println!("### Cold start\n");
    let mut login: Vec<u32> = users.iter().filter_map(|u| u.login_us).collect();
    let mut first: Vec<u32> = users.iter().filter_map(|u| u.first_summary_us).collect();
    let mut open: Vec<u32> = users
        .iter()
        .flat_map(|u| u.open_us.iter().copied())
        .collect();
    login.sort_unstable();
    first.sort_unstable();
    open.sort_unstable();
    println!("| step | n | p50 ms | p95 ms | max ms |\n|---|---:|---:|---:|---:|");
    for (name, v) in [
        ("login", &login),
        ("first summary", &first),
        ("first screen (5 requests in parallel)", &open),
    ] {
        println!(
            "| {name} | {} | {} | {} | {} |",
            v.len(),
            fmt_ms(stats::percentile(v, 0.5)),
            fmt_ms(stats::percentile(v, 0.95)),
            fmt_ms(v.last().copied().unwrap_or(0)),
        );
    }
    let login_429: u32 = users.iter().map(|u| u.login_429).sum();
    println!("\nLogin answered 429 (and was retried) {login_429} times.\n");

    println!("### Event streams\n");
    let mut sse = stats::SseStats::default();
    let mut hello = Vec::new();
    for s in users.iter().flat_map(|u| u.streams.iter()) {
        sse.opened += s.opened;
        sse.hello += s.hello;
        sse.invalidate += s.invalidate;
        sse.change += s.change;
        sse.reset += s.reset;
        sse.error += s.error;
        sse.keepalive += s.keepalive;
        sse.bytes += s.bytes;
        sse.drops += s.drops;
        sse.reconnects += s.reconnects;
        sse.stalls += s.stalls;
        sse.max_gap_ms = sse.max_gap_ms.max(s.max_gap_ms);
        for (k, v) in &s.refused {
            *sse.refused.entry(*k).or_insert(0) += v;
        }
        hello.extend(s.hello_us.iter().copied());
    }
    hello.sort_unstable();
    println!(
        "- streams opened {} (users: {}), dropped while running {}, reopened {}, stalled waits (35 s without a byte) {}, refused when opening {:?}",
        sse.opened, args.users, sse.drops, sse.reconnects, sse.stalls, sse.refused
    );
    println!(
        "- time to `hello`: p50 {} ms, p95 {} ms, max {} ms; longest silence on a stream {:.1} s",
        fmt_ms(stats::percentile(&hello, 0.5)),
        fmt_ms(stats::percentile(&hello, 0.95)),
        fmt_ms(hello.last().copied().unwrap_or(0)),
        f64::from(sse.max_gap_ms) / 1000.0,
    );
    println!(
        "- messages: hello {}, invalidate {}, change {}, reset {}, error {}, keepalive {}; {:.1} KB received per stream",
        sse.hello,
        sse.invalidate,
        sse.change,
        sse.reset,
        sse.error,
        sse.keepalive,
        sse.bytes as f64 / 1024.0 / sse.opened.max(1) as f64,
    );
    println!();

    let from = args.ramp * 1000;
    let to = (args.ramp + args.duration) * 1000;
    let srv = procs::usage(&res.server_samples, from, to);
    let mck = procs::usage(&res.mock_samples, from, to);
    let srv_ramp = procs::usage(&res.server_samples, 0, from.max(1));
    println!("### Processes\n");
    println!(
        "| process | RSS idle MB | RSS peak MB | RSS avg steady MB | RSS after MB | CPU avg steady % | CPU peak 1 s % | CPU avg ramp % | open files idle | open files max |\n|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
    );
    println!(
        "| ap-server | {:.0} | {:.0} | {:.0} | {:.0} | {:.0} | {:.0} | {:.0} | {} | {} |",
        res.server_idle.rss_kb as f64 / 1024.0,
        srv.rss_peak_mb,
        srv.rss_avg_mb,
        res.server_after.rss_kb as f64 / 1024.0,
        srv.cpu_avg_pct,
        srv.cpu_peak_pct,
        srv_ramp.cpu_avg_pct,
        res.server_idle.fds.unwrap_or(0),
        srv.fds_max,
    );
    println!(
        "| ap-mockes | {:.0} | {:.0} | {:.0} | - | {:.0} | {:.0} | - | {} | {} |",
        res.mock_idle.rss_kb as f64 / 1024.0,
        mck.rss_peak_mb,
        mck.rss_avg_mb,
        mck.cpu_avg_pct,
        mck.cpu_peak_pct,
        res.mock_idle.fds.unwrap_or(0),
        mck.fds_max,
    );
    println!(
        "\nCPU is the share of one core (200 means two cores busy); the driver, the mock, and the server share this machine.\n"
    );

    println!("### Requests that reached the mock\n");
    let user_total: usize = users.iter().map(|u| u.samples.len()).sum();
    let user_steady: usize = users
        .iter()
        .map(|u| u.samples.iter().filter(|s| s.t_ms >= ramp_ms).count())
        .sum();
    let user_reads: usize = users
        .iter()
        .map(|u| {
            u.samples
                .iter()
                .filter(|s| !s.label.starts_with("mut.") && s.label != "login")
                .count()
        })
        .sum();
    let (mock_total, mock_writes, mock_steady, in_flight_steady) =
        match (&res.mock0, &res.mock_steady0, &res.mock1) {
            (Some(a), Some(s), Some(b)) => (
                b.requests.saturating_sub(a.requests + 1),
                b.writes.saturating_sub(a.writes),
                b.requests.saturating_sub(s.requests + 1),
                Some(b.max_in_flight),
            ),
            _ => (0, 0, 0, None),
        };
    println!(
        "| window | requests of the users | requests at the mock | ratio |\n|---|---:|---:|---:|"
    );
    println!(
        "| whole run | {user_total} | {mock_total} | {:.1} users per mock request |",
        user_total as f64 / mock_total.max(1) as f64
    );
    println!(
        "| steady window | {user_steady} | {mock_steady} | {:.1} users per mock request |",
        user_steady as f64 / mock_steady.max(1) as f64
    );
    println!(
        "\nWrites that reached the mock: {mock_writes} (users made {} changes). Requests per second at the mock in the steady window: {:.1}. Most requests handled at the same time at the mock since the steady window began: {}.\n",
        users.iter().map(|u| u.mutations).sum::<u64>(),
        mock_steady as f64 / steady_s,
        in_flight_steady.map_or("unknown".to_owned(), |n| n.to_string()),
    );

    let (log_lines, bad_lines) = count_log_lines(&workdir.join("server.log"));
    println!("### Server log\n");
    println!("{log_lines} lines, {} warnings or errors.", bad_lines.len());
    for l in bad_lines.iter().take(5) {
        println!("- `{l}`");
    }
    let (_, mock_bad) = count_log_lines(&workdir.join("mock.log"));
    if !mock_bad.is_empty() {
        println!(
            "\nMock log: {} warnings or errors, first: `{}`",
            mock_bad.len(),
            mock_bad[0]
        );
    }
    println!(
        "\nWall time of the users: {:.1} s; {} actions, {} changes.\n",
        res.wall.as_secs_f64(),
        users.iter().map(|u| u.actions).sum::<u64>(),
        users.iter().map(|u| u.mutations).sum::<u64>(),
    );

    // One line for scripts to collect.
    println!(
        "RESULT\t{}\t{}\t{}\t{}\t{:.1}\t{}\t{}\t{}\t{}\t{:.0}\t{:.0}\t{}\t{}\t{}\t{}\t{}",
        args.label,
        args.mode.name(),
        args.users,
        n,
        n as f64 / steady_s,
        fmt_ms(p50),
        fmt_ms(p95),
        fmt_ms(p99),
        total_failed,
        srv.rss_peak_mb,
        srv.cpu_avg_pct,
        srv.fds_max,
        user_steady,
        mock_steady,
        sse.drops + sse.stalls + sse.refused.values().sum::<u32>(),
        user_reads,
    );

    if let Some(path) = &args.json {
        let rows_json: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "endpoint": r.label, "n": r.n, "p50_ms": stats::ms(r.p50), "p95_ms": stats::ms(r.p95),
                    "p99_ms": stats::ms(r.p99), "max_ms": stats::ms(r.max), "not_modified": r.not_modified,
                    "failed": r.failed, "avg_bytes": r.avg_bytes,
                })
            })
            .collect();
        let doc = json!({
            "label": args.label, "mode": args.mode.name(), "users": args.users,
            "requests": n, "rps": n as f64 / steady_s, "p50_ms": stats::ms(p50), "p95_ms": stats::ms(p95),
            "p99_ms": stats::ms(p99), "failed": total_failed,
            "server": {"rss_idle_mb": res.server_idle.rss_kb as f64 / 1024.0, "rss_peak_mb": srv.rss_peak_mb,
                       "rss_after_mb": res.server_after.rss_kb as f64 / 1024.0, "cpu_avg_pct": srv.cpu_avg_pct,
                       "fds_max": srv.fds_max},
            "mock": {"requests_whole": mock_total, "requests_steady": mock_steady, "max_in_flight": in_flight_steady},
            "server_rss_mb_per_second": res.server_samples.iter()
                .map(|s| json!([s.t_ms as f64 / 1000.0, s.rss_kb as f64 / 1024.0]))
                .collect::<Vec<_>>(),
            "user_requests_steady": user_steady,
            "sse": {"opened": sse.opened, "drops": sse.drops, "stalls": sse.stalls, "resets": sse.reset},
            "endpoints": rows_json,
        });
        if let Err(e) = std::fs::write(path, serde_json::to_string_pretty(&doc).unwrap_or_default())
        {
            eprintln!("cannot write {}: {e}", path.display());
        }
    }
}
