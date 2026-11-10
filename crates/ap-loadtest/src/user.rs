//! One virtual user: signs in (or just opens the app), loads the first screen, then does what an
//! administrator does for a while: browses windows of the lists, the overview, the grid, details,
//! and the `_cat`, ILM, and other screens, with think time between actions, a poll of `summary`
//! like the UI's refresh interval, an event stream held open on the cluster being viewed, and
//! now and then a change.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Method;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::rng::Rng;
use crate::sse;
use crate::stats::{Sample, SseStats, UserOut};

/// What every user of a run shares.
pub struct Cfg {
    /// `http://127.0.0.1:PORT` of the server under test.
    pub base: String,
    /// The server has an application login (`--dev-auth`).
    pub login: bool,
    /// Every user signs in as the same account (one shared snapshot) instead of their own.
    pub shared_account: Option<(String, String)>,
    /// Cluster ids with their weights (a user picks one at start and sometimes switches).
    pub clusters: Vec<(String, u64)>,
    /// The screens the users visit, with their weights (see [`SCREENS`]).
    pub screens: Vec<(&'static str, u64)>,
    pub think_ms: (u64, u64),
    pub poll: Duration,
    pub mutations_per_hour: f64,
    pub timeout: Duration,
    pub t0: Instant,
    pub end: Instant,
    pub seed: u64,
    /// Count a 404 of a read that may legitimately be one (a name that is gone) as a failure.
    pub strict: bool,
}

struct Resp {
    status: u16,
    us: u32,
    body: Vec<u8>,
    gzip: bool,
}

impl Resp {
    fn json(&self) -> Option<Value> {
        if self.body.is_empty() {
            return None;
        }
        if self.gzip {
            let mut text = Vec::new();
            flate2::read::GzDecoder::new(&self.body[..])
                .read_to_end(&mut text)
                .ok()?;
            serde_json::from_slice(&text).ok()
        } else {
            serde_json::from_slice(&self.body).ok()
        }
    }
}

/// The HTTP side: one client (own connections, like one browser), the session cookie, the ETags
/// the "browser cache" holds, and the samples.
struct Http {
    client: reqwest::Client,
    base: String,
    timeout: Duration,
    t0: Instant,
    strict: bool,
    cookie: Mutex<Option<String>>,
    etags: Mutex<HashMap<String, String>>,
    samples: Mutex<Vec<Sample>>,
    errors: Mutex<BTreeMap<String, u32>>,
}

impl Http {
    fn new(cfg: &Cfg) -> Self {
        Http {
            client: reqwest::Client::builder()
                .pool_idle_timeout(Duration::from_secs(60))
                .build()
                .expect("http client"),
            base: cfg.base.clone(),
            timeout: cfg.timeout,
            t0: cfg.t0,
            strict: cfg.strict,
            cookie: Mutex::new(None),
            etags: Mutex::new(HashMap::new()),
            samples: Mutex::new(Vec::new()),
            errors: Mutex::new(BTreeMap::new()),
        }
    }

    fn cookie(&self) -> Option<String> {
        self.cookie
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn get(&self, label: &'static str, path: &str) -> Resp {
        self.call(label, Method::GET, path, None, &[]).await
    }

    /// A read for which `allowed` (the whole set) is expected, unless the run is strict: then a
    /// 404 is a failure too, to find reads that do not work at all.
    async fn get_allowing(&self, label: &'static str, path: &str, allowed: &[u16]) -> Resp {
        let allowed = if self.strict && allowed.contains(&404) {
            &[][..]
        } else {
            allowed
        };
        self.call(label, Method::GET, path, None, allowed).await
    }

    async fn send(
        &self,
        label: &'static str,
        method: Method,
        path: &str,
        body: &Value,
        allowed: &[u16],
    ) -> Resp {
        self.call(label, method, path, Some(body.to_string()), allowed)
            .await
    }

    /// `allowed` is the whole set of statuses the scenario expects; empty means any 2xx or 304.
    async fn call(
        &self,
        label: &'static str,
        method: Method,
        path: &str,
        body: Option<String>,
        allowed: &[u16],
    ) -> Resp {
        let is_get = method == Method::GET;
        let mut rb = self
            .client
            .request(method, format!("{}{path}", self.base))
            .timeout(self.timeout)
            .header("accept-encoding", "gzip");
        if let Some(c) = self.cookie() {
            rb = rb.header("cookie", c);
        }
        if is_get {
            if let Some(tag) = self
                .etags
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(path)
            {
                rb = rb.header("if-none-match", tag);
            }
        } else {
            rb = rb
                .header("x-requested-with", "aperio")
                .header("content-type", "application/json")
                .body(body.unwrap_or_default());
        }
        let t_ms = self.t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let start = Instant::now();
        let result = match rb.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let gzip = resp
                    .headers()
                    .get("content-encoding")
                    .is_some_and(|v| v.as_bytes() == b"gzip");
                for v in resp.headers().get_all("set-cookie") {
                    if let Some(pair) = v.to_str().ok().and_then(|s| s.split(';').next())
                        && pair.starts_with("ap_session=")
                        && pair.len() > "ap_session=".len()
                    {
                        *self.cookie.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(pair.to_owned());
                    }
                }
                if is_get
                    && let Some(tag) = resp.headers().get("etag").and_then(|v| v.to_str().ok())
                {
                    let mut tags = self.etags.lock().unwrap_or_else(|e| e.into_inner());
                    if tags.len() > 128 {
                        tags.clear();
                    }
                    tags.insert(path.to_owned(), tag.to_owned());
                }
                match resp.bytes().await {
                    Ok(b) => Ok((status, b.to_vec(), gzip)),
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        let us = start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32;
        let (status, body, gzip) = match result {
            Ok(r) => r,
            Err(e) => {
                let kind = if e.is_timeout() {
                    "timeout"
                } else if e.is_connect() {
                    "connect"
                } else if e.is_body() {
                    "body"
                } else {
                    "other"
                };
                *self
                    .errors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(kind.to_owned())
                    .or_insert(0) += 1;
                (0, Vec::new(), false)
            }
        };
        let ok = if allowed.is_empty() {
            (200..300).contains(&status) || status == 304
        } else {
            allowed.contains(&status)
        };
        self.samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Sample {
                label,
                t_ms,
                us,
                status,
                bytes: body.len().min(u32::MAX as usize) as u32,
                ok,
            });
        Resp {
            status,
            us,
            body,
            gzip,
        }
    }
}

/// The screens a user visits and how often, per mille of the actions. `misc` is a handful of
/// small reads (relocations, aliases, templates, repositories, cluster settings, capabilities,
/// allocation); `planned` is the planned moves of the Relocating tab, whose answer is the big
/// desired-balance document.
pub const SCREENS: &[(&str, u64)] = &[
    ("indices", 220),
    ("overview", 180),
    ("grid", 120),
    ("nodes", 90),
    ("detail", 120),
    ("node-detail", 80),
    ("cat", 80),
    ("ilm", 50),
    ("misc", 53),
    ("planned", 7),
];

/// The weights of `names` (all screens when empty); an unknown name is an error.
pub fn pick_screens(names: &[String]) -> Result<Vec<(&'static str, u64)>, String> {
    if names.is_empty() {
        return Ok(SCREENS.to_vec());
    }
    names
        .iter()
        .map(|n| {
            SCREENS
                .iter()
                .find(|(s, _)| s == n)
                .copied()
                .ok_or_else(|| {
                    let known: Vec<&str> = SCREENS.iter().map(|(s, _)| *s).collect();
                    format!("unknown screen {n:?}, the screens are {}", known.join(", "))
                })
        })
        .collect()
}

const QUERIES: &[&str] = &[
    "logs",
    "metrics",
    ".ds-",
    "nginx",
    "k8s",
    "audit",
    "app",
    "2026.10",
    "logs-*-2026.10.*",
    "kibana",
];
const INDEX_SORTS: &[&str] = &[
    "name", "health", "status", "pri", "rep", "docs", "store", "created",
];
const NODE_SORTS: &[&str] = &[
    "name", "ip", "master", "heap", "ram", "cpu", "load", "disk", "version",
];
const ROLES: &[&str] = &[
    "hot",
    "warm",
    "cold",
    "master",
    "data",
    "ingest",
    "coordinating",
];
const CAT_APIS: &[&str] = &[
    "nodes",
    "health",
    "allocation",
    "count",
    "master",
    "nodeattrs",
    "thread_pool",
    "recovery",
    "plugins",
    "templates",
    "pending_tasks",
    "tasks",
];

struct Stream {
    task: JoinHandle<()>,
    stats: Arc<Mutex<SseStats>>,
}

pub struct User {
    id: usize,
    cfg: Arc<Cfg>,
    h: Http,
    rng: Rng,
    cluster: String,
    names: Vec<String>,
    nodes: Vec<String>,
    total: u64,
    last_window: Option<String>,
    stream: Option<Stream>,
    done_streams: Vec<Arc<Mutex<SseStats>>>,
    open_us: Vec<u32>,
    first_summary_us: Option<u32>,
    login_us: Option<u32>,
    login_429: u32,
    actions: u64,
    mutations: u64,
}

impl User {
    pub fn new(id: usize, cfg: Arc<Cfg>) -> Self {
        let mut rng = Rng::new(cfg.seed.wrapping_add(id as u64 * 7919 + 1));
        let sum: u64 = cfg.clusters.iter().map(|c| c.1).sum();
        let mut pick = rng.below(sum.max(1));
        let mut cluster = cfg.clusters[0].0.clone();
        for (c, w) in &cfg.clusters {
            if pick < *w {
                cluster = c.clone();
                break;
            }
            pick -= w;
        }
        User {
            id,
            h: Http::new(&cfg),
            cfg,
            rng,
            cluster,
            names: Vec::new(),
            nodes: Vec::new(),
            total: 50_000,
            last_window: None,
            stream: None,
            done_streams: Vec::new(),
            open_us: Vec::new(),
            first_summary_us: None,
            login_us: None,
            login_429: 0,
            actions: 0,
            mutations: 0,
        }
    }

    fn api(&self, rest: &str) -> String {
        format!("/api/c/{}/{rest}", self.cluster)
    }

    fn rng_think(&mut self) -> Duration {
        Duration::from_millis(self.rng.range(self.cfg.think_ms.0, self.cfg.think_ms.1))
    }

    fn pick_cluster(&mut self) -> String {
        let sum: u64 = self.cfg.clusters.iter().map(|c| c.1).sum();
        let mut pick = self.rng.below(sum.max(1));
        for (c, w) in &self.cfg.clusters {
            if pick < *w {
                return c.clone();
            }
            pick -= w;
        }
        self.cfg.clusters[0].0.clone()
    }

    /// Signs in, honoring `Retry-After` of a 429 the way the login form would (it retries).
    async fn sign_in(&mut self) {
        let (user, password) = match &self.cfg.shared_account {
            Some(a) => a.clone(),
            None => (
                format!("user{:03}", self.id),
                format!("pw-{:03}-secret", self.id),
            ),
        };
        let body = json!({"username": user, "password": password});
        let start = Instant::now();
        for _ in 0..8 {
            let r = self
                .h
                .send("login", Method::POST, "/api/auth/login", &body, &[200, 429])
                .await;
            if r.status == 429 {
                self.login_429 += 1;
                tokio::time::sleep(Duration::from_millis(1000 + self.rng.below(500))).await;
                continue;
            }
            break;
        }
        self.login_us = Some(start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32);
    }

    /// The first screen of a cluster: what the browser fetches in parallel on arrival.
    async fn open(&mut self) {
        if let Some(s) = self.stream.take() {
            s.task.abort();
            self.done_streams.push(s.stats);
        }
        let start = Instant::now();
        let summary = self.api("summary");
        let indices = self.api("indices?offset=0&limit=200&sort=name&dir=asc");
        let nodes = self.api("nodes?offset=0&limit=200&sort=name&dir=asc");
        let overview = self.api("overview?offset=0&limit=40&sort=name&dir=asc");
        let grid = self.api("grid?bucket=1000&node_bucket=20&limit=200");
        let (s, i, n, _, _) = tokio::join!(
            self.h.get("summary", &summary),
            self.h.get("indices", &indices),
            self.h.get("nodes", &nodes),
            self.h.get("overview", &overview),
            self.h.get("grid.agg", &grid),
        );
        if self.first_summary_us.is_none() {
            self.first_summary_us = Some(s.us);
        }
        if let Some(v) = s.json()
            && let Some(c) = v["counts"]["indices"].as_u64()
        {
            self.total = c;
        }
        self.learn_indices(&i);
        if let Some(v) = n.json() {
            self.nodes = v["rows"]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter_map(|r| r["name"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
        }
        self.last_window = Some(indices);
        self.open_us
            .push(start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32);
        let stats = Arc::new(Mutex::new(SseStats::default()));
        let task = tokio::spawn(sse::run(
            self.h.client.clone(),
            format!("{}{}", self.cfg.base, self.api("events")),
            self.h.cookie(),
            self.cfg.end,
            Arc::clone(&stats),
        ));
        self.stream = Some(Stream { task, stats });
    }

    fn learn_indices(&mut self, r: &Resp) {
        if let Some(v) = r.json()
            && let Some(rows) = v["rows"].as_array()
        {
            for row in rows {
                if let Some(n) = row["name"].as_str() {
                    if self.names.len() < 2000 {
                        self.names.push(n.to_owned());
                    } else {
                        let i = self.rng.below(2000) as usize;
                        self.names[i] = n.to_owned();
                    }
                }
            }
        }
    }

    fn name(&mut self) -> String {
        if self.names.is_empty() {
            "logs-app-orders-2026.10.01".to_owned()
        } else {
            self.rng.pick(&self.names).clone()
        }
    }

    fn node(&mut self) -> String {
        if self.nodes.is_empty() {
            "node-001".to_owned()
        } else {
            self.rng.pick(&self.nodes).clone()
        }
    }

    /// `&q=..&health=..&status=..` of a list screen, empty most of the time.
    fn index_filter(&mut self) -> String {
        let mut f = String::new();
        if self.rng.chance(35) {
            f += &format!("&q={}", self.rng.pick(QUERIES));
        }
        if self.rng.chance(20) {
            f += &format!(
                "&health={}",
                self.rng.pick(&["red", "yellow", "red,yellow", "green"])
            );
        }
        if self.rng.chance(8) {
            f += &format!("&status={}", self.rng.pick(&["open", "close"]));
        }
        f
    }

    async fn screen_indices(&mut self) {
        let sort = *self.rng.pick(INDEX_SORTS);
        let dir = *self.rng.pick(&["asc", "desc"]);
        let filter = self.index_filter();
        let limit = *self.rng.pick(&[100u64, 200]);
        let mut offset = if filter.is_empty() {
            self.rng.below(self.total.saturating_sub(limit))
        } else {
            0
        };
        let label = if filter.is_empty() {
            "indices"
        } else {
            "indices.filter"
        };
        for _ in 0..self.rng.range(1, 3) {
            let path = self.api(&format!(
                "indices?offset={offset}&limit={limit}&sort={sort}&dir={dir}{filter}"
            ));
            let r = self.h.get(label, &path).await;
            self.learn_indices(&r);
            let matched = r.json().and_then(|v| v["matched"].as_u64()).unwrap_or(0);
            self.last_window = Some(path);
            offset += limit;
            if offset >= matched {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    async fn screen_overview(&mut self) {
        let sort = *self.rng.pick(INDEX_SORTS);
        let dir = *self.rng.pick(&["asc", "desc"]);
        let filter = self.index_filter();
        let limit = *self.rng.pick(&[20u64, 40, 60]);
        let mut offset = if filter.is_empty() {
            self.rng.below(self.total.saturating_sub(limit))
        } else {
            0
        };
        let label = if filter.is_empty() {
            "overview"
        } else {
            "overview.filter"
        };
        for _ in 0..self.rng.range(1, 3) {
            let path = self.api(&format!(
                "overview?offset={offset}&limit={limit}&sort={sort}&dir={dir}{filter}"
            ));
            self.h.get(label, &path).await;
            offset += limit;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    async fn screen_grid(&mut self) {
        let path = if self.rng.chance(50) {
            let limit = *self.rng.pick(&[100u64, 200]);
            let offset = self.rng.below(self.total.saturating_sub(limit));
            self.api(&format!("grid?offset={offset}&limit={limit}"))
        } else {
            let (bucket, node_bucket) =
                *self
                    .rng
                    .pick(&[(100u64, 1u64), (250, 1), (500, 10), (1000, 20), (2000, 50)]);
            self.api(&format!(
                "grid?bucket={bucket}&node_bucket={node_bucket}&limit=200"
            ))
        };
        let label = if path.contains("bucket=") {
            "grid.agg"
        } else {
            "grid.slice"
        };
        self.h.get(label, &path).await;
    }

    async fn screen_nodes(&mut self) {
        let sort = *self.rng.pick(NODE_SORTS);
        let dir = *self.rng.pick(&["asc", "desc"]);
        let mut filter = String::new();
        if self.rng.chance(30) {
            let node = self.node();
            filter += &format!("&q={}", &node[..node.len().min(5)]);
        }
        if self.rng.chance(30) {
            filter += &format!("&role={}", self.rng.pick(ROLES));
        }
        let path = self.api(&format!(
            "nodes?offset=0&limit=200&sort={sort}&dir={dir}{filter}"
        ));
        self.h
            .get(
                if filter.is_empty() {
                    "nodes"
                } else {
                    "nodes.filter"
                },
                &path,
            )
            .await;
    }

    async fn screen_index_detail(&mut self) {
        let name = self.name();
        let detail = self.api(&format!("indices/{name}?sections=settings,mappings,stats"));
        let shards = self.api(&format!("shards?index={name}"));
        let ilm = self.api(&format!("indices/{name}/ilm"));
        let aliases = self.api(&format!("indices/{name}/aliases"));
        tokio::join!(
            self.h
                .get_allowing("index.detail", &detail, &[200, 304, 404]),
            self.h
                .get_allowing("index.shards", &shards, &[200, 304, 404]),
            self.h.get_allowing("index.ilm", &ilm, &[200, 304, 404]),
            self.h
                .get_allowing("index.aliases", &aliases, &[200, 304, 404]),
        );
        if self.rng.chance(50) {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let stats = self.api(&format!("indices/{name}?sections=stats"));
            self.h
                .get_allowing("index.stats", &stats, &[200, 304, 404])
                .await;
        }
    }

    async fn screen_node_detail(&mut self) {
        let name = self.node();
        let path = self.api(&format!("nodes/{name}"));
        self.h.get("node.detail", &path).await;
    }

    async fn screen_cat(&mut self) {
        if self.rng.chance(30) {
            let path = self.api("cat");
            self.h.get("cat.list", &path).await;
        }
        if self.rng.chance(35) {
            let q = if self.rng.chance(50) {
                format!("&q={}", self.rng.pick(QUERIES))
            } else {
                String::new()
            };
            let offset = if q.is_empty() {
                self.rng.below(2000)
            } else {
                0
            };
            let path = self.api(&format!("cat/shards?offset={offset}&limit=200{q}"));
            self.h.get("cat.shards", &path).await;
        } else {
            let api = *self.rng.pick(CAT_APIS);
            let path = self.api(&format!("cat/{api}?offset=0&limit=200"));
            self.h.get("cat.other", &path).await;
        }
    }

    async fn screen_ilm(&mut self) {
        let status = self.api("ilm/status");
        let policies = self.api("ilm/policies?offset=0&limit=200");
        let indices = self.api("ilm/indices?offset=0&limit=200");
        tokio::join!(
            self.h.get("ilm.status", &status),
            self.h.get("ilm.policies", &policies),
            self.h.get("ilm.indices", &indices),
        );
    }

    async fn screen_misc(&mut self) {
        let (label, rest) = *self.rng.pick(&[
            ("relocations", "relocations"),
            ("relocations.settings", "relocations/settings"),
            ("aliases", "aliases?offset=0&limit=200"),
            ("templates", "templates/composable?offset=0&limit=200"),
            ("repositories", "repositories"),
            ("cluster.settings", "settings"),
            ("capabilities", "capabilities"),
            ("allocation", "allocation"),
        ]);
        let path = self.api(rest);
        // A 404 is allowed unless the run is strict: some of these screens are not there on
        // every cluster.
        self.h.get_allowing(label, &path, &[200, 304, 404]).await;
    }

    /// One thing the user does: a screen of reads.
    async fn action(&mut self) {
        self.actions += 1;
        if self.cfg.clusters.len() > 1 && self.rng.chance(8) {
            let next = self.pick_cluster();
            if next != self.cluster {
                self.cluster = next;
                self.names.clear();
                self.open().await;
                return;
            }
        }
        let sum: u64 = self.cfg.screens.iter().map(|s| s.1).sum();
        let mut pick = self.rng.below(sum.max(1));
        let mut screen = self.cfg.screens[0].0;
        for (name, weight) in &self.cfg.screens {
            if pick < *weight {
                screen = name;
                break;
            }
            pick -= weight;
        }
        match screen {
            "indices" => self.screen_indices().await,
            "overview" => self.screen_overview().await,
            "grid" => self.screen_grid().await,
            "nodes" => self.screen_nodes().await,
            "detail" => self.screen_index_detail().await,
            "node-detail" => self.screen_node_detail().await,
            "cat" => self.screen_cat().await,
            "ilm" => self.screen_ilm().await,
            "planned" => {
                let path = self.api("relocations/planned");
                self.h
                    .get_allowing("relocations.planned", &path, &[200, 304, 404])
                    .await;
            }
            _ => self.screen_misc().await,
        }
    }

    /// The refresh tick of the UI: `summary` with the ETag of the last answer, and the visible
    /// window again when the snapshot changed.
    async fn poll(&mut self) {
        let path = self.api("summary");
        let r = self.h.get("summary.poll", &path).await;
        if r.status == 200
            && let Some(w) = self.last_window.clone()
        {
            self.h.get("window.refetch", &w).await;
        }
    }

    /// A change: an index setting, a bulk operation, the allocation switch, a replica count, or
    /// a shard move. Those that invalidate the snapshots do so for every user of the cluster.
    async fn mutate(&mut self) {
        self.mutations += 1;
        let name = self.name();
        match self.rng.below(100) {
            0..=34 => {
                let path = self.api(&format!("indices/{name}/settings"));
                let body = json!({"settings": {"index.refresh_interval": "5s"}});
                self.h
                    .send("mut.index_settings", Method::PUT, &path, &body, &[])
                    .await;
            }
            35..=59 => {
                let path = self.api("indices/ops");
                let names = [name, self.name(), self.name()];
                let action = *self.rng.pick(&["refresh", "flush"]);
                let body = json!({"action": action, "target": {"names": names}});
                self.h
                    .send("mut.ops", Method::POST, &path, &body, &[])
                    .await;
            }
            60..=74 => {
                let path = self.api("allocation");
                self.h
                    .send(
                        "mut.allocation",
                        Method::PUT,
                        &path,
                        &json!({"enable": "all"}),
                        &[],
                    )
                    .await;
            }
            75..=84 => {
                let path = self.api(&format!("indices/{name}/settings"));
                let body = json!({"settings": {"index.number_of_replicas": "1"}});
                self.h
                    .send("mut.replicas", Method::PUT, &path, &body, &[])
                    .await;
            }
            _ => {
                let path = self.api(&format!("shards?index={name}"));
                let shards = self
                    .h
                    .get_allowing("index.shards", &path, &[200, 304, 404])
                    .await;
                let pick = shards.json().and_then(|v| {
                    let list = v["shards"].as_array()?.clone();
                    let started: Vec<&Value> = list
                        .iter()
                        .filter(|s| s["state"] == "STARTED" && s["node"].is_string())
                        .collect();
                    let s = started.get(self.rng.below(started.len() as u64) as usize)?;
                    Some((s["shard"].as_u64()?, s["node"].as_str()?.to_owned()))
                });
                if let Some((shard, from)) = pick {
                    let to = self.node();
                    let path = self.api("shards/relocate");
                    let body =
                        json!({"index": name, "shard": shard, "from_node": from, "to_node": to});
                    // Elasticsearch may refuse a move (the same node, a decider): a 400 is an answer.
                    self.h
                        .send("mut.relocate", Method::POST, &path, &body, &[200, 400])
                        .await;
                }
            }
        }
    }

    pub async fn run(mut self, start_delay: Duration) -> UserOut {
        tokio::time::sleep(start_delay).await;
        if self.cfg.login {
            self.h.get_allowing("pre.me", "/api/auth/me", &[401]).await;
            self.h
                .get_allowing("pre.clusters", "/api/clusters", &[200, 401])
                .await;
            self.sign_in().await;
        } else {
            self.h.get("pre.me", "/api/auth/me").await;
        }
        let r = self.h.get("clusters", "/api/clusters").await;
        if let Some(v) = r.json() {
            let known: Vec<&str> = v["clusters"]
                .as_array()
                .map(|a| a.iter().filter_map(|c| c["id"].as_str()).collect())
                .unwrap_or_default();
            if !known.contains(&self.cluster.as_str()) {
                *self
                    .h
                    .errors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry("cluster missing from the list".to_owned())
                    .or_insert(0) += 1;
            }
        }
        self.open().await;

        let jitter =
            Duration::from_millis(self.rng.below(self.cfg.poll.as_millis() as u64 / 2 + 1));
        let mut next_poll = Instant::now() + self.cfg.poll + jitter;
        let mean = if self.cfg.mutations_per_hour > 0.0 {
            3600.0 / self.cfg.mutations_per_hour
        } else {
            f64::INFINITY
        };
        let mut next_mutation = self.next_mutation(mean);
        let mut next_action = Instant::now() + self.rng_think();
        loop {
            let wake = next_poll
                .min(next_action)
                .min(next_mutation)
                .min(self.cfg.end);
            tokio::time::sleep_until(wake.into()).await;
            let now = Instant::now();
            if now >= self.cfg.end {
                break;
            }
            if now >= next_mutation {
                self.mutate().await;
                next_mutation = self.next_mutation(mean);
            }
            if Instant::now() >= next_poll {
                self.poll().await;
                next_poll = Instant::now() + self.cfg.poll;
            }
            if Instant::now() >= next_action {
                self.action().await;
                next_action = Instant::now() + self.rng_think();
            }
        }
        self.finish()
    }

    fn next_mutation(&mut self, mean: f64) -> Instant {
        if mean.is_finite() {
            Instant::now() + Duration::from_secs_f64(self.rng.exp(mean))
        } else {
            // Never: far enough away that `min` ignores it.
            Instant::now() + Duration::from_secs(10 * 365 * 86400)
        }
    }

    fn finish(mut self) -> UserOut {
        if let Some(s) = self.stream.take() {
            s.task.abort();
            self.done_streams.push(s.stats);
        }
        let streams = self
            .done_streams
            .iter()
            .map(|s| std::mem::take(&mut *s.lock().unwrap_or_else(|e| e.into_inner())))
            .collect();
        UserOut {
            samples: std::mem::take(&mut *self.h.samples.lock().unwrap_or_else(|e| e.into_inner())),
            streams,
            login_us: self.login_us,
            login_429: self.login_429,
            open_us: self.open_us,
            first_summary_us: self.first_summary_us,
            transport_errors: std::mem::take(
                &mut *self.h.errors.lock().unwrap_or_else(|e| e.into_inner()),
            ),
            actions: self.actions,
            mutations: self.mutations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_default_to_all_and_reject_unknown_names() {
        assert_eq!(pick_screens(&[]).expect("all").len(), SCREENS.len());
        let two = pick_screens(&["grid".to_owned(), "ilm".to_owned()]).expect("two");
        assert_eq!(two.iter().map(|s| s.0).collect::<Vec<_>>(), ["grid", "ilm"]);
        assert!(
            pick_screens(&["nope".to_owned()])
                .unwrap_err()
                .contains("unknown screen")
        );
    }

    #[test]
    fn the_weights_add_up_to_a_thousand() {
        assert_eq!(SCREENS.iter().map(|s| s.1).sum::<u64>(), 1000);
    }
}
