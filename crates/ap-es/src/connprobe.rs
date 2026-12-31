//! The staged connection test behind `POST /api/connection-test` (`docs/ARCHITECTURE.md` 5.42):
//! it probes one cluster stage by stage and says where it fails: DNS, TCP, TLS, HTTP,
//! authentication, Elasticsearch identity, and a minimal read. Each failed stage carries the
//! diagnosis of [`crate::diagnosis`].
//!
//! The stages up to TCP are done by hand (a name lookup, a plain connection), the rest by one
//! `GET /` over a fresh client of the same target (so the TLS settings are exactly the ones the
//! normal path uses: the same `EsClient`, built from the same target) and one
//! `GET _cluster/health?filter_path=status,cluster_name`. What the server answers is reduced to
//! stage results; the body of an answer that does not come from Elasticsearch is never returned,
//! only a classification (its status and whether it was HTML, empty, or text), so the route
//! cannot be used to read banners or pages of other services.
//!
//! The interpretation of the answers is pure ([`interpret_root`], [`interpret_health`]) and unit
//! tested with captures of live answers; only [`run`] does I/O. Time is capped per stage and in
//! total ([`Limits`]); redirects are never followed (the client's policy).

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use ap_api::{
    AdviceParam, ConnectionTestResponse, Diagnosis, ProbeStage, ProbeStageId, ProbeStatus,
};

use crate::client::{BasicAuth, EsClient, ProbeReply};
use crate::diagnosis::{
    self, TcpFailure, Transport, classify_transport, diagnose_dns, diagnose_failure,
    diagnose_not_elasticsearch, diagnose_tcp, diagnose_transport, diagnose_transport_with,
};
use crate::error::EsError;

/// Every outcome code a stage can carry, for the test that checks the frontend has wording for
/// each (`web/src/lib/connectionTest.ts`).
pub const CODES: &[&str] = &[
    "dns_ok",
    "dns_ip_literal",
    "dns_failed",
    "tcp_ok",
    "tcp_failed",
    "tls_ok",
    "tls_unchecked",
    "tls_not_used",
    "tls_failed",
    "http_ok",
    "http_failed",
    "auth_ok",
    "auth_open",
    "auth_failed",
    "front_refused",
    "auth_unknown",
    "needs_credentials",
    "identity_ok",
    "identity_version",
    "identity_opensearch",
    "identity_failed",
    "health_ok",
    "health_red",
    "health_failed",
    "not_reached",
    "out_of_time",
];

/// Time caps of the test.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub dns: Duration,
    pub tcp: Duration,
    /// `GET /` including the TLS handshake.
    pub root: Duration,
    pub health: Duration,
    /// The whole test.
    pub total: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            dns: Duration::from_secs(3),
            tcp: Duration::from_secs(4),
            root: Duration::from_secs(6),
            health: Duration::from_secs(5),
            total: Duration::from_secs(14),
        }
    }
}

/// What the server decided and the test cannot know.
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    /// Whether the server lets a user skip certificate verification (`allow_insecure`): the fix
    /// for an untrusted certificate is worded differently when it does not.
    pub insecure_allowed: bool,
    /// Whether the client presents a certificate to the cluster (mutual TLS,
    /// `clusters[].client_cert_file`).
    pub client_cert: bool,
    /// Set when that certificate is expired or not valid yet (Aperio checks the dates itself:
    /// Elasticsearch 8.19 sends the same alert as for an untrusted certificate).
    pub client_cert_problem: Option<crate::identity::CertDateProblem>,
}

/// What the test learned about the account it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountOutcome {
    /// No account was given, or the answer says nothing about it.
    NotTested,
    /// Elasticsearch accepted the account.
    Accepted,
    /// Elasticsearch rejected the account (401, or a refusal that looks the same).
    Rejected,
}

/// The result of [`run`].
#[derive(Debug, Clone)]
pub struct ProbeRun {
    pub response: ConnectionTestResponse,
    pub account: AccountOutcome,
}

const MAX_BODY: usize = 64 * 1024;
const MAX_RAW: usize = 300;

fn ms(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

fn param(name: &str, value: impl Into<String>) -> AdviceParam {
    AdviceParam {
        name: name.to_owned(),
        value: value.into(),
    }
}

fn cut(s: &str) -> String {
    match s.char_indices().nth(MAX_RAW) {
        Some((at, _)) => format!("{}...", &s[..at]),
        None => s.to_owned(),
    }
}

fn stage(id: ProbeStageId, status: ProbeStatus, code: &str) -> ProbeStage {
    ProbeStage {
        stage: id,
        status,
        ms: 0,
        code: code.to_owned(),
        params: Vec::new(),
        diagnosis: None,
        raw: None,
    }
}

fn failed(
    id: ProbeStageId,
    code: &str,
    diagnosis: Option<Diagnosis>,
    raw: Option<String>,
) -> ProbeStage {
    ProbeStage {
        diagnosis,
        raw: raw.map(|r| cut(&r)),
        ..stage(id, ProbeStatus::Failed, code)
    }
}

fn skipped(id: ProbeStageId, code: &str) -> ProbeStage {
    stage(id, ProbeStatus::Skipped, code)
}

fn with_params(mut s: ProbeStage, params: Vec<AdviceParam>) -> ProbeStage {
    s.params = params;
    s
}

const ORDER: [ProbeStageId; 7] = [
    ProbeStageId::Dns,
    ProbeStageId::Tcp,
    ProbeStageId::Tls,
    ProbeStageId::Http,
    ProbeStageId::Auth,
    ProbeStageId::Identity,
    ProbeStageId::Health,
];

/// Appends a `not_reached` line for every stage after the last one in `stages`.
fn fill_rest(stages: &mut Vec<ProbeStage>, code: &str) {
    for id in ORDER.iter().skip(stages.len()) {
        stages.push(skipped(*id, code));
    }
}

// ---------------------------------------------------------------- the pure part

/// What `GET /` made of the stages from TLS to identity.
#[derive(Debug, Clone)]
pub struct RootStages {
    /// The stages TLS, HTTP, authentication, and identity, in that order (as many as were
    /// reached, then `not_reached` lines up to identity).
    pub stages: Vec<ProbeStage>,
    pub account: AccountOutcome,
    /// True when the account (or an open cluster) was accepted and the health read can run.
    pub can_read: bool,
}

#[derive(serde::Deserialize)]
struct RootDoc {
    cluster_name: Option<String>,
    version: Option<VersionDoc>,
}

#[derive(serde::Deserialize)]
struct VersionDoc {
    number: Option<String>,
    distribution: Option<String>,
}

/// The cluster name and version of a `GET /` body that is Elasticsearch's, or None.
fn parse_root(body: &[u8]) -> Option<(String, String, Option<String>)> {
    let doc: RootDoc = serde_json::from_slice(body).ok()?;
    let version = doc.version?;
    Some((doc.cluster_name?, version.number?, version.distribution))
}

fn is_tls_family(t: Transport) -> bool {
    matches!(
        t,
        Transport::TlsUntrusted
            | Transport::TlsHostname
            | Transport::TlsExpired
            | Transport::ClientCertRequired
            | Transport::ClientCertRejected
            | Transport::ClientCertExpired
            | Transport::HttpsToHttp
    )
}

/// Adds what the server knows about its own rules to a TLS diagnosis: whether skipping
/// verification is allowed.
/// A client certificate that is outside its validity window explains a client-certificate alert
/// (`required`, `rejected`, or `expired`) better than the alert does, whatever its wording: the
/// dates were checked locally and are named in the cause.
fn client_cert_dates(d: Diagnosis, facts: &Facts) -> Diagnosis {
    let Some(problem) = facts.client_cert_problem else {
        return d;
    };
    if !facts.client_cert
        || !matches!(
            d.primary.code.as_str(),
            "client_cert_required" | "client_cert_rejected" | "client_cert_expired"
        )
    {
        return d;
    }
    crate::diagnosis::client_cert_date_diagnosis(problem)
}

fn annotate_tls(mut d: Diagnosis, facts: &Facts) -> Diagnosis {
    if matches!(
        d.primary.code.as_str(),
        "tls_untrusted" | "tls_hostname" | "tls_expired"
    ) {
        d.primary.params.push(param(
            "insecure_allowed",
            if facts.insecure_allowed {
                "true"
            } else {
                "false"
            },
        ));
    }
    d
}

/// Reads the answer to `GET /` (or its failure) into the stages TLS, HTTP, authentication, and
/// identity. `https` and `insecure` describe the address; `account` says whether credentials
/// were sent; `took` is the time the request took.
pub fn interpret_root(
    result: Result<ProbeReply, EsError>,
    https: bool,
    insecure: bool,
    account: bool,
    facts: &Facts,
    took: Duration,
) -> RootStages {
    let tls_ok = || {
        if !https {
            skipped(ProbeStageId::Tls, "tls_not_used")
        } else {
            let mut s = if insecure {
                stage(ProbeStageId::Tls, ProbeStatus::Warn, "tls_unchecked")
            } else {
                stage(ProbeStageId::Tls, ProbeStatus::Ok, "tls_ok")
            };
            // The client certificate was part of the handshake the stage describes.
            if facts.client_cert {
                s.params.push(param("client_cert", "true"));
            }
            s
        }
    };
    let out = |stages: Vec<ProbeStage>, outcome, can_read| {
        let mut stages = stages;
        // These four stages are the 3rd to the 6th of the whole test.
        let have = stages.len();
        for id in &ORDER[2 + have..ORDER.len() - 1] {
            stages.push(skipped(*id, "not_reached"));
        }
        RootStages {
            stages,
            account: outcome,
            can_read,
        }
    };

    let reply = match result {
        Ok(reply) => reply,
        Err(EsError::Unavailable(message)) => {
            let class = classify_transport(&message);
            // `connection failed` is reqwest's own phrase for a failure while connecting (TCP and
            // TLS), `request failed` for one after; a timeout over https that already got its TCP
            // connection is most likely a handshake or an answer that never came, and the TLS
            // line is where it is shown.
            let in_tls = is_tls_family(class)
                || (https
                    && (message.starts_with("connection failed") || class == Transport::Timeout));
            let diagnosis = annotate_tls(
                client_cert_dates(
                    diagnose_transport_with(&message, Some(https), facts.client_cert),
                    facts,
                ),
                facts,
            );
            let mut stage_failed = failed(
                if in_tls {
                    ProbeStageId::Tls
                } else {
                    ProbeStageId::Http
                },
                if in_tls { "tls_failed" } else { "http_failed" },
                Some(diagnosis),
                Some(message),
            );
            stage_failed.ms = ms(took);
            let stages = if in_tls {
                vec![stage_failed]
            } else {
                vec![tls_ok(), stage_failed]
            };
            return out(stages, AccountOutcome::NotTested, false);
        }
        Err(other) => {
            let mut s = failed(
                ProbeStageId::Http,
                "http_failed",
                Some(diagnosis::unknown()),
                Some(other.to_string()),
            );
            s.ms = ms(took);
            return out(vec![tls_ok(), s], AccountOutcome::NotTested, false);
        }
    };

    let status = reply.status;
    let success = (200..300).contains(&status);
    let failure = (!success).then(|| match EsError::from_response(status, &reply.body) {
        EsError::Unauthorized(f)
        | EsError::Forbidden(f)
        | EsError::NotFound(f)
        | EsError::Conflict(f)
        | EsError::Es(f) => f,
        // `from_response` never builds another variant.
        _ => crate::error::EsFailure {
            status,
            ..Default::default()
        },
    });
    let es_shaped = failure
        .as_ref()
        .is_some_and(|f| f.kind.is_some() || f.reason.is_some());

    // HTTP: an answer that is not Elasticsearch's and says "I am broken" (a gateway status, a
    // redirect, a page that is not found) ends the test here.
    let foreign_failure = failure.as_ref().is_some_and(|f| {
        !es_shaped
            && (f.status >= 500
                || (300..400).contains(&f.status)
                || f.status == 429
                || (f.status == 404 && f.shape != crate::error::BodyShape::Json))
    });
    let mut http = stage(ProbeStageId::Http, ProbeStatus::Ok, "http_ok");
    http.ms = ms(took);
    http.params = vec![param("status", status.to_string())];
    if (300..400).contains(&status) || foreign_failure {
        let f = failure.as_ref().expect("a failure");
        let mut s = failed(ProbeStageId::Http, "http_failed", diagnose_failure(f), None);
        s.ms = ms(took);
        s.params = vec![
            param("status", status.to_string()),
            param("body", f.shape.name()),
        ];
        return out(vec![tls_ok(), s], AccountOutcome::NotTested, false);
    }
    let mut stages = vec![tls_ok(), http];

    // Authentication.
    match status {
        200..=299 => {
            let root = parse_root(&reply.body);
            if root.is_none() {
                // A page or JSON of something else: neither an account nor an open cluster.
                stages.push(skipped(ProbeStageId::Auth, "auth_unknown"));
                stages.push(failed(
                    ProbeStageId::Identity,
                    "identity_failed",
                    Some(diagnose_not_elasticsearch()),
                    None,
                ));
                return out(stages, AccountOutcome::NotTested, false);
            }
            stages.push(stage(
                ProbeStageId::Auth,
                ProbeStatus::Ok,
                if account { "auth_ok" } else { "auth_open" },
            ));
            let (name, version, distribution) = root.expect("checked");
            let mut identity = if distribution
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case("opensearch"))
            {
                stage(
                    ProbeStageId::Identity,
                    ProbeStatus::Warn,
                    "identity_opensearch",
                )
            } else if matches!(major(&version), Some(8 | 9)) {
                stage(ProbeStageId::Identity, ProbeStatus::Ok, "identity_ok")
            } else {
                stage(
                    ProbeStageId::Identity,
                    ProbeStatus::Warn,
                    "identity_version",
                )
            };
            identity.params = vec![param("cluster_name", name), param("version", version)];
            stages.push(identity);
            let outcome = if account {
                AccountOutcome::Accepted
            } else {
                AccountOutcome::NotTested
            };
            RootStages {
                stages,
                account: outcome,
                can_read: true,
            }
        }
        401 | 403 => {
            let f = failure.expect("a failure");
            let diagnosis = diagnose_failure(&f);
            let raw = es_shaped.then(|| f.reason.clone().unwrap_or_default());
            if !es_shaped {
                // A 401 or 403 that is not Elasticsearch's (a proxy, a firewall, a web server in
                // front of it): the account was never tested, and the cluster did not ask.
                let mut refused = failed(ProbeStageId::Auth, "front_refused", diagnosis, None);
                refused.params = vec![
                    param("status", status.to_string()),
                    param("body", f.shape.name()),
                ];
                stages.push(refused);
                stages.push(skipped(ProbeStageId::Identity, "not_reached"));
                return RootStages {
                    stages,
                    account: AccountOutcome::NotTested,
                    can_read: false,
                };
            }
            if !account {
                // Reachable and asking for credentials: as far as the test can go without an account.
                stages.push(skipped(ProbeStageId::Auth, "needs_credentials"));
                stages.push(skipped(ProbeStageId::Identity, "needs_credentials"));
                return RootStages {
                    stages,
                    account: AccountOutcome::NotTested,
                    can_read: false,
                };
            }
            // A 403 from Elasticsearch's own security means the account is valid but may not read
            // `GET /`; ReadonlyREST and a proxy answer unknown credentials the same way, so only
            // the native refusal counts as accepted.
            let native_refusal = status == 403
                && diagnosis
                    .as_ref()
                    .is_some_and(|d| d.primary.code == "forbidden_privilege");
            if native_refusal {
                stages.push(stage(ProbeStageId::Auth, ProbeStatus::Ok, "auth_ok"));
                stages.push(failed(
                    ProbeStageId::Identity,
                    "identity_failed",
                    diagnosis,
                    raw,
                ));
                return RootStages {
                    stages,
                    account: AccountOutcome::Accepted,
                    can_read: false,
                };
            }
            stages.push(failed(ProbeStageId::Auth, "auth_failed", diagnosis, raw));
            let rejected = es_shaped;
            RootStages {
                stages: {
                    stages.push(skipped(ProbeStageId::Identity, "not_reached"));
                    stages
                },
                account: if rejected {
                    AccountOutcome::Rejected
                } else {
                    AccountOutcome::NotTested
                },
                can_read: false,
            }
        }
        _ => {
            // Elasticsearch answered, with an error the login does not explain (a 5xx, a 4xx).
            let f = failure.expect("a failure");
            let diagnosis = diagnose_failure(&f).or_else(|| Some(diagnosis::unknown()));
            let raw = es_shaped.then(|| f.reason.clone().unwrap_or_default());
            stages.push(skipped(ProbeStageId::Auth, "auth_unknown"));
            stages.push(failed(
                ProbeStageId::Identity,
                "identity_failed",
                diagnosis,
                raw,
            ));
            RootStages {
                stages,
                account: AccountOutcome::NotTested,
                can_read: false,
            }
        }
    }
}

/// The major version of `8.19.12`, or None.
fn major(version: &str) -> Option<u32> {
    version.split('.').next()?.parse().ok()
}

#[derive(serde::Deserialize)]
struct HealthDoc {
    cluster_name: Option<String>,
    status: Option<String>,
}

/// Reads the answer to the minimal read into the health stage.
pub fn interpret_health(result: Result<ProbeReply, EsError>, took: Duration) -> ProbeStage {
    let mut s = match result {
        Err(EsError::Unavailable(message)) => failed(
            ProbeStageId::Health,
            "health_failed",
            Some(diagnose_transport(&message, None)),
            Some(message),
        ),
        Err(other) => failed(
            ProbeStageId::Health,
            "health_failed",
            Some(diagnosis::unknown()),
            Some(other.to_string()),
        ),
        Ok(reply) if (200..300).contains(&reply.status) => {
            match serde_json::from_slice::<HealthDoc>(&reply.body) {
                Ok(HealthDoc {
                    cluster_name: Some(name),
                    status: Some(status),
                }) => {
                    let red = status == "red";
                    with_params(
                        stage(
                            ProbeStageId::Health,
                            if red {
                                ProbeStatus::Warn
                            } else {
                                ProbeStatus::Ok
                            },
                            if red { "health_red" } else { "health_ok" },
                        ),
                        vec![param("status", status), param("cluster_name", name)],
                    )
                }
                _ => failed(
                    ProbeStageId::Health,
                    "health_failed",
                    Some(diagnose_not_elasticsearch()),
                    None,
                ),
            }
        }
        Ok(reply) => {
            let status = reply.status;
            let f = match EsError::from_response(status, &reply.body) {
                EsError::Unauthorized(f)
                | EsError::Forbidden(f)
                | EsError::NotFound(f)
                | EsError::Conflict(f)
                | EsError::Es(f) => f,
                _ => crate::error::EsFailure {
                    status,
                    ..Default::default()
                },
            };
            let es_shaped = f.kind.is_some() || f.reason.is_some();
            let diagnosis = diagnose_failure(&f).or_else(|| Some(diagnosis::unknown()));
            let raw = es_shaped.then(|| f.reason.clone().unwrap_or_default());
            let mut s = failed(ProbeStageId::Health, "health_failed", diagnosis, raw);
            s.params = vec![param("status", status.to_string())];
            s
        }
    };
    s.ms = ms(took);
    s
}

// ---------------------------------------------------------------- the I/O part

fn tcp_failure(e: &std::io::Error) -> TcpFailure {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::ConnectionRefused => TcpFailure::Refused,
        ErrorKind::TimedOut => TcpFailure::TimedOut,
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => TcpFailure::Unreachable,
        _ => TcpFailure::Other,
    }
}

/// Which failure explains most when several addresses failed differently: a refusal says more
/// than a silence, a silence more than anything else.
fn rank(f: TcpFailure) -> u8 {
    match f {
        TcpFailure::Refused => 3,
        TcpFailure::Unreachable => 2,
        TcpFailure::TimedOut => 1,
        TcpFailure::Other => 0,
    }
}

async fn dns_stage(host: &str, port: u16, cap: Duration) -> (ProbeStage, Vec<SocketAddr>) {
    let started = Instant::now();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return (
            stage(ProbeStageId::Dns, ProbeStatus::Ok, "dns_ip_literal"),
            vec![SocketAddr::new(ip, port)],
        );
    }
    let lookup = tokio::time::timeout(cap, tokio::net::lookup_host((bare, port))).await;
    let mut s = match lookup {
        Ok(Ok(found)) => {
            let addrs: Vec<SocketAddr> = found.collect();
            if addrs.is_empty() {
                failed(
                    ProbeStageId::Dns,
                    "dns_failed",
                    Some(diagnose_dns(
                        "failed to lookup address information: no addresses",
                    )),
                    None,
                )
            } else {
                let mut s = with_params(
                    stage(ProbeStageId::Dns, ProbeStatus::Ok, "dns_ok"),
                    vec![param("addresses", addrs.len().to_string())],
                );
                s.ms = ms(started.elapsed());
                return (s, addrs);
            }
        }
        Ok(Err(e)) => {
            let text = crate::client::scrub_host(e.to_string(), bare);
            failed(
                ProbeStageId::Dns,
                "dns_failed",
                Some(diagnose_dns(&text)),
                Some(text),
            )
        }
        Err(_) => failed(
            ProbeStageId::Dns,
            "dns_failed",
            Some(diagnose_dns("")),
            Some("the lookup did not finish in time".to_owned()),
        ),
    };
    s.ms = ms(started.elapsed());
    (s, Vec::new())
}

async fn tcp_stage(addrs: &[SocketAddr], cap: Duration) -> ProbeStage {
    let started = Instant::now();
    let deadline = started + cap;
    let mut worst: Option<(TcpFailure, String)> = None;
    let tried = &addrs[..addrs.len().min(4)];
    for (i, addr) in tried.iter().enumerate() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let share = left / u32::try_from(tried.len() - i).unwrap_or(1);
        match tokio::time::timeout(
            share.max(Duration::from_millis(300)).min(left),
            tokio::net::TcpStream::connect(addr),
        )
        .await
        {
            Ok(Ok(stream)) => {
                drop(stream);
                let mut s = stage(ProbeStageId::Tcp, ProbeStatus::Ok, "tcp_ok");
                s.ms = ms(started.elapsed());
                return s;
            }
            Ok(Err(e)) => {
                let f = tcp_failure(&e);
                if worst.as_ref().is_none_or(|(w, _)| rank(f) > rank(*w)) {
                    worst = Some((f, e.to_string()));
                }
            }
            Err(_) => {
                if worst.is_none() {
                    worst = Some((TcpFailure::TimedOut, "no answer in time".to_owned()));
                }
            }
        }
    }
    let (kind, text) = worst.unwrap_or((TcpFailure::TimedOut, "no answer in time".to_owned()));
    let mut s = failed(
        ProbeStageId::Tcp,
        "tcp_failed",
        Some(diagnose_tcp(kind)),
        Some(text),
    );
    s.ms = ms(started.elapsed());
    s
}

/// Runs the whole test against `client`'s target. `client` is only read for its address and
/// settings: the requests go through a fresh client of the same target.
pub async fn run(client: &EsClient, auth: &BasicAuth, facts: &Facts, limits: &Limits) -> ProbeRun {
    let started = Instant::now();
    let account = !auth.is_anonymous();
    // Whether the client has a certificate is a fact of the client, not of the caller.
    let facts = &Facts {
        client_cert: client.has_client_identity(),
        client_cert_problem: client.client_cert_date_problem(),
        ..*facts
    };
    let remaining = || limits.total.saturating_sub(started.elapsed());
    let finish = |stages: Vec<ProbeStage>, outcome: AccountOutcome| {
        let ok = stages.iter().all(|s| s.status != ProbeStatus::Failed);
        ProbeRun {
            response: ConnectionTestResponse {
                ok,
                total_ms: ms(started.elapsed()),
                insecure: client.insecure(),
                with_credentials: account,
                stages,
            },
            account: outcome,
        }
    };

    let Ok(url) = reqwest::Url::parse(client.base_url()) else {
        let mut stages = vec![failed(
            ProbeStageId::Dns,
            "dns_failed",
            Some(diagnosis::unknown()),
            None,
        )];
        fill_rest(&mut stages, "not_reached");
        return finish(stages, AccountOutcome::NotTested);
    };
    let https = url.scheme() == "https";
    let host = url.host_str().unwrap_or_default().to_owned();
    let port = url
        .port_or_known_default()
        .unwrap_or(if https { 443 } else { 80 });

    // DNS and TCP.
    let (dns, addrs) = dns_stage(&host, port, limits.dns.min(remaining())).await;
    let dns_failed = dns.status == ProbeStatus::Failed;
    let mut stages = vec![dns];
    if dns_failed {
        fill_rest(&mut stages, "not_reached");
        return finish(stages, AccountOutcome::NotTested);
    }
    let tcp = tcp_stage(&addrs, limits.tcp.min(remaining())).await;
    let tcp_failed = tcp.status == ProbeStatus::Failed;
    stages.push(tcp);
    if tcp_failed {
        fill_rest(&mut stages, "not_reached");
        return finish(stages, AccountOutcome::NotTested);
    }

    // TLS, HTTP, authentication, identity: one GET / over a client of its own.
    let Ok(probe) = client.fresh() else {
        stages.push(failed(
            ProbeStageId::Tls,
            "tls_failed",
            Some(diagnosis::unknown()),
            None,
        ));
        fill_rest(&mut stages, "not_reached");
        return finish(stages, AccountOutcome::NotTested);
    };
    let left = remaining();
    if left.is_zero() {
        fill_rest(&mut stages, "out_of_time");
        return finish(stages, AccountOutcome::NotTested);
    }
    let sent = Instant::now();
    let reply = probe
        .probe_get(auth, "/", limits.root.min(left), MAX_BODY)
        .await;
    let root = interpret_root(
        reply,
        https,
        client.insecure(),
        account,
        facts,
        sent.elapsed(),
    );
    stages.extend(root.stages);

    // The minimal read, only for an account (or an open cluster) that was accepted.
    if root.can_read {
        let left = remaining();
        if left.is_zero() {
            stages.push(skipped(ProbeStageId::Health, "out_of_time"));
        } else {
            let sent = Instant::now();
            let reply = probe
                .probe_get(
                    auth,
                    "/_cluster/health?filter_path=status,cluster_name",
                    limits.health.min(left),
                    MAX_BODY,
                )
                .await;
            stages.push(interpret_health(reply, sent.elapsed()));
        }
    } else {
        // "Needs credentials" only where the cluster said so (a 401 on `GET /`); any other stop,
        // a wrong scheme or a page that is not Elasticsearch, is just not reached.
        let asked = stages.iter().any(|s| s.code == "needs_credentials");
        fill_rest(
            &mut stages,
            if asked && !account && root.account != AccountOutcome::Rejected {
                "needs_credentials"
            } else {
                "not_reached"
            },
        );
    }
    finish(stages, root.account)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/fixtures/connection/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap_or_else(|e| panic!("fixture {name}: {e}"))
    }

    fn reply(status: u16, body: &[u8]) -> Result<ProbeReply, EsError> {
        Ok(ProbeReply {
            status,
            body: body.to_vec(),
            truncated: false,
            elastic_product: false,
        })
    }

    const FACTS: Facts = Facts {
        insecure_allowed: true,
        client_cert: false,
        client_cert_problem: None,
    };

    fn root(
        result: Result<ProbeReply, EsError>,
        https: bool,
        insecure: bool,
        account: bool,
    ) -> RootStages {
        interpret_root(
            result,
            https,
            insecure,
            account,
            &FACTS,
            Duration::from_millis(12),
        )
    }

    /// `(stage, status, code)` of every stage.
    fn shape(stages: &[ProbeStage]) -> Vec<(ProbeStageId, ProbeStatus, &str)> {
        stages
            .iter()
            .map(|s| (s.stage, s.status, s.code.as_str()))
            .collect()
    }

    use ProbeStageId::{Auth, Http, Identity, Tls};
    use ProbeStatus::{Failed, Ok as Pass, Skipped, Warn};

    #[test]
    fn every_stage_code_has_wording() {
        let ts = include_str!("../../../web/src/lib/connectionTest.ts");
        for code in CODES {
            assert!(
                ts.contains(&format!("  {code}: {{")),
                "web/src/lib/connectionTest.ts has no wording entry `{code}`"
            );
        }
    }

    #[test]
    fn an_account_on_es_8_and_9_passes_every_stage() {
        for name in ["es8_root_200.json", "es9_root_200.json"] {
            let r = root(reply(200, &fixture(name)), true, false, true);
            assert_eq!(
                shape(&r.stages),
                vec![
                    (Tls, Pass, "tls_ok"),
                    (Http, Pass, "http_ok"),
                    (Auth, Pass, "auth_ok"),
                    (Identity, Pass, "identity_ok"),
                ],
                "{name}"
            );
            assert_eq!(r.account, AccountOutcome::Accepted);
            assert!(r.can_read);
            let id = &r.stages[3];
            assert_eq!(id.params[0].value, "docker-cluster");
            assert!(
                id.params[1]
                    .value
                    .starts_with(if name.contains("es8") { "8." } else { "9." })
            );
        }
    }

    #[test]
    fn without_credentials_the_401_is_as_far_as_it_goes() {
        for name in ["es8_401_missing.json", "es9_401_missing.json"] {
            let r = root(reply(401, &fixture(name)), true, false, false);
            assert_eq!(
                shape(&r.stages),
                vec![
                    (Tls, Pass, "tls_ok"),
                    (Http, Pass, "http_ok"),
                    (Auth, Skipped, "needs_credentials"),
                    (Identity, Skipped, "needs_credentials"),
                ],
                "{name}"
            );
            assert_eq!(r.account, AccountOutcome::NotTested);
            assert!(!r.can_read);
            assert!(r.stages.iter().all(|s| s.status != Failed));
        }
    }

    #[test]
    fn a_wrong_password_fails_authentication_with_the_live_diagnosis() {
        let r = root(
            reply(401, &fixture("es8_401_unable.json")),
            true,
            false,
            true,
        );
        assert_eq!(
            shape(&r.stages),
            vec![
                (Tls, Pass, "tls_ok"),
                (Http, Pass, "http_ok"),
                (Auth, Failed, "auth_failed"),
                (Identity, Skipped, "not_reached"),
            ]
        );
        let d = r.stages[2].diagnosis.as_ref().unwrap();
        assert_eq!(d.primary.code, "auth_rejected");
        assert_eq!(d.also_possible[0].code, "auth_after_restart");
        assert!(
            r.stages[2]
                .raw
                .as_deref()
                .unwrap()
                .contains("unable to authenticate")
        );
        assert_eq!(r.account, AccountOutcome::Rejected);
    }

    #[test]
    fn a_native_403_on_the_root_means_the_account_is_valid() {
        let r = root(
            reply(403, &fixture("es8_403_privilege.json")),
            true,
            false,
            true,
        );
        assert_eq!(
            shape(&r.stages),
            vec![
                (Tls, Pass, "tls_ok"),
                (Http, Pass, "http_ok"),
                (Auth, Pass, "auth_ok"),
                (Identity, Failed, "identity_failed"),
            ]
        );
        let d = r.stages[3].diagnosis.as_ref().unwrap();
        assert_eq!(d.primary.code, "forbidden_privilege");
        assert_eq!(r.account, AccountOutcome::Accepted);
    }

    #[test]
    fn a_403_that_is_not_the_native_privilege_refusal_is_not_an_accepted_account() {
        // The text of an access layer other than Elasticsearch's own security (it has no entry in
        // the catalog, so the raw text is shown and no cause is guessed).
        let body = br#"{"error":{"type":"forbidden_response","reason":"Forbidden by an access layer"},"status":403}"#;
        let r = root(reply(403, body), true, false, true);
        assert_eq!(r.stages[2].status, Failed);
        assert_eq!(
            r.stages[2].diagnosis.as_ref().unwrap().primary.code,
            "unknown"
        );
        assert_eq!(
            r.stages[2].raw.as_deref(),
            Some("Forbidden by an access layer")
        );
        assert_eq!(r.account, AccountOutcome::Rejected);
    }

    #[test]
    fn a_401_or_403_of_a_proxy_is_not_the_cluster_asking_for_credentials() {
        for (status, body, code) in [
            (
                401,
                "<html>401 Authorization Required</html>",
                "unauthorized_front",
            ),
            (403, "<html>403 Forbidden</html>", "forbidden_front"),
            (403, "", "forbidden_front"),
        ] {
            for account in [false, true] {
                let r = root(reply(status, body.as_bytes()), true, false, account);
                assert_eq!(r.stages[2].status, Failed, "{status} {account}");
                assert_eq!(r.stages[2].code, "front_refused");
                assert_eq!(r.stages[2].diagnosis.as_ref().unwrap().primary.code, code);
                assert!(r.stages[2].raw.is_none(), "no raw text of a foreign answer");
                assert_eq!(r.account, AccountOutcome::NotTested);
                assert!(!r.can_read);
            }
        }
    }

    #[test]
    fn an_open_cluster_answers_without_an_account() {
        let r = root(
            reply(200, &fixture("es9_root_200.json")),
            false,
            false,
            false,
        );
        assert_eq!(
            shape(&r.stages),
            vec![
                (Tls, Skipped, "tls_not_used"),
                (Http, Pass, "http_ok"),
                (Auth, Pass, "auth_open"),
                (Identity, Pass, "identity_ok"),
            ]
        );
        assert!(r.can_read);
        assert_eq!(r.account, AccountOutcome::NotTested);
    }

    #[test]
    fn skipped_verification_is_flagged_and_other_versions_are_warned_about() {
        let r = root(reply(200, &fixture("es8_root_200.json")), true, true, true);
        assert_eq!(r.stages[0].status, Warn);
        assert_eq!(r.stages[0].code, "tls_unchecked");
        let seven = br#"{"cluster_name":"c","version":{"number":"7.17.9"}}"#;
        let r = root(reply(200, seven), true, false, true);
        assert_eq!(r.stages[3].status, Warn);
        assert_eq!(r.stages[3].code, "identity_version");
        let os =
            br#"{"cluster_name":"c","version":{"number":"2.11.0","distribution":"opensearch"}}"#;
        let r = root(reply(200, os), true, false, true);
        assert_eq!(r.stages[3].code, "identity_opensearch");
        let ten = br#"{"cluster_name":"c","version":{"number":"10.0.0"}}"#;
        assert_eq!(
            root(reply(200, ten), true, false, true).stages[3].code,
            "identity_version"
        );
    }

    #[test]
    fn a_page_that_is_not_elasticsearch_fails_identity_and_returns_none_of_its_body() {
        let page = b"<html><title>Secret admin console</title>token=abc</html>";
        let r = root(reply(200, page), true, false, true);
        assert_eq!(r.stages[2].code, "auth_unknown");
        assert_eq!(r.stages[3].code, "identity_failed");
        assert_eq!(
            r.stages[3].diagnosis.as_ref().unwrap().primary.code,
            "not_elasticsearch"
        );
        let json = serde_json::to_string(&r.stages).unwrap();
        assert!(
            !json.contains("Secret") && !json.contains("token=abc"),
            "{json}"
        );
        // JSON of another shape is no better.
        let r = root(reply(200, br#"{"hello":"world"}"#), true, false, true);
        assert_eq!(r.stages[3].code, "identity_failed");
    }

    #[test]
    fn proxy_answers_end_the_test_at_http_and_return_only_a_classification() {
        for (status, body, code) in [
            (
                503,
                &b"<html>internal host names: db1.corp</html>"[..],
                "gateway_unavailable",
            ),
            (502, b"", "gateway_bad"),
            (504, b"upstream timed out", "gateway_timeout"),
            (302, b"", "redirect"),
        ] {
            let r = root(reply(status, body), true, false, true);
            assert_eq!(r.stages[0].code, "tls_ok");
            assert_eq!(
                (r.stages[1].stage, r.stages[1].status),
                (Http, Failed),
                "{status}"
            );
            assert_eq!(r.stages[1].diagnosis.as_ref().unwrap().primary.code, code);
            assert_eq!(r.stages.len(), 4);
            assert!(r.stages[2..].iter().all(|s| s.status == Skipped));
            let json = serde_json::to_string(&r.stages).unwrap();
            assert!(
                !json.contains("db1.corp") && !json.contains("upstream"),
                "{json}"
            );
            assert!(r.stages[1].raw.is_none(), "no raw text of a foreign answer");
        }
    }

    #[test]
    fn an_es_native_503_is_not_a_proxy_failure() {
        let body = br#"{"error":{"type":"some_new_exception","reason":"x"},"status":503}"#;
        let r = root(reply(503, body), true, false, true);
        assert_eq!(r.stages[1].status, Pass);
        assert_eq!(r.stages[3].status, Failed);
        // Elasticsearch said it, so it is shown as it came, with no specific diagnosis.
        assert_eq!(
            r.stages[3].diagnosis.as_ref().unwrap().primary.code,
            "unknown"
        );
        assert_eq!(r.stages[3].raw.as_deref(), Some("x"));
    }

    #[test]
    fn transport_failures_land_on_the_right_stage() {
        let unavailable = |m: &str| Err(EsError::Unavailable(m.to_owned()));
        // An untrusted certificate, https to http, a handshake that never ends: TLS.
        for (https, text, code) in [
            (
                true,
                "connection failed: invalid peer certificate: UnknownIssuer",
                "tls_untrusted",
            ),
            (
                true,
                "connection failed: received corrupt message of type InvalidContentType",
                "https_to_http",
            ),
            (true, "request timed out", "timeout"),
            (
                true,
                "connection failed: Connection reset by peer (os error 54)",
                "connection_reset",
            ),
        ] {
            let r = root(unavailable(text), https, false, true);
            assert_eq!(
                (r.stages[0].stage, r.stages[0].status),
                (Tls, Failed),
                "{text}"
            );
            assert_eq!(r.stages[0].code, "tls_failed");
            assert_eq!(r.stages[0].diagnosis.as_ref().unwrap().primary.code, code);
            assert_eq!(r.stages.len(), 4);
        }
        // http to a TLS port: the connection is closed: HTTP.
        let r = root(
            unavailable("request failed: connection closed before message completed"),
            false,
            false,
            true,
        );
        assert_eq!(
            shape(&r.stages)[..2],
            [
                (Tls, Skipped, "tls_not_used"),
                (Http, Failed, "http_failed")
            ]
        );
        let d = r.stages[1].diagnosis.as_ref().unwrap();
        assert_eq!(d.primary.code, "empty_reply");
        assert_eq!(d.primary.uncertainty, ap_api::Uncertainty::U2);
        // After a good handshake a reset is the HTTP stage.
        let r = root(
            unavailable("request failed: Connection reset by peer (os error 54)"),
            true,
            false,
            true,
        );
        assert_eq!(
            shape(&r.stages)[..2],
            [(Tls, Pass, "tls_ok"), (Http, Failed, "http_failed")]
        );
    }

    #[test]
    fn a_tls_failure_says_when_the_server_forbids_skipping_verification() {
        let text = "connection failed: invalid peer certificate: UnknownIssuer";
        let forbidden = Facts {
            insecure_allowed: false,
            client_cert: false,
            client_cert_problem: None,
        };
        let r = interpret_root(
            Err(EsError::Unavailable(text.to_owned())),
            true,
            false,
            false,
            &forbidden,
            Duration::ZERO,
        );
        let d = r.stages[0].diagnosis.as_ref().unwrap();
        assert!(
            d.primary
                .params
                .iter()
                .any(|p| p.name == "insecure_allowed" && p.value == "false")
        );
        let r = root(
            Err(EsError::Unavailable(text.to_owned())),
            true,
            false,
            false,
        );
        let d = r.stages[0].diagnosis.as_ref().unwrap();
        assert!(
            d.primary
                .params
                .iter()
                .any(|p| p.name == "insecure_allowed" && p.value == "true")
        );
    }

    #[test]
    fn the_health_read() {
        for name in ["es8_health_200.json", "es9_health_200.json"] {
            let s = interpret_health(reply(200, &fixture(name)), Duration::from_millis(5));
            assert_eq!((s.status, s.code.as_str()), (Pass, "health_ok"), "{name}");
            assert_eq!(s.params[0].value, "green");
            assert_eq!(s.ms, 5);
        }
        let red = br#"{"cluster_name":"c","status":"red"}"#;
        let s = interpret_health(reply(200, red), Duration::ZERO);
        assert_eq!((s.status, s.code.as_str()), (Warn, "health_red"));
        // The privilege hint of a refused account.
        let s = interpret_health(
            reply(403, &fixture("es8_403_privilege.json")),
            Duration::ZERO,
        );
        assert_eq!((s.status, s.code.as_str()), (Failed, "health_failed"));
        let d = s.diagnosis.unwrap();
        assert_eq!(d.primary.code, "forbidden_privilege");
        assert!(
            d.primary
                .params
                .iter()
                .any(|p| p.value == "cluster:monitor/health")
        );
        assert!(
            d.primary
                .params
                .iter()
                .any(|p| p.value == "monitor,manage,all")
        );
        // A timeout and a 503 from Elasticsearch that has no entry.
        let s = interpret_health(
            Err(EsError::Unavailable("request timed out".into())),
            Duration::ZERO,
        );
        assert_eq!(s.diagnosis.unwrap().primary.code, "timeout");
        let body = br#"{"error":{"type":"some_new_exception","reason":"x"},"status":503}"#;
        let s = interpret_health(reply(503, body), Duration::ZERO);
        assert_eq!(s.diagnosis.unwrap().primary.code, "unknown");
        // Something that is not Elasticsearch answered 200.
        let s = interpret_health(reply(200, b"<html>"), Duration::ZERO);
        assert_eq!(s.diagnosis.unwrap().primary.code, "not_elasticsearch");
    }

    #[test]
    fn a_failure_of_an_error_stage_never_holds_a_credential() {
        // The raw text of a transport failure is already scrubbed of the host by the client; the
        // reason of an Elasticsearch error is passed as it came and holds no password.
        let r = root(
            reply(401, &fixture("es9_401_unable.json")),
            true,
            false,
            true,
        );
        let json = serde_json::to_string(&r.stages)
            .unwrap()
            .to_ascii_lowercase();
        for bad in ["authorization", "wrongpw", "password"] {
            assert!(!json.contains(bad), "{bad}");
        }
    }

    #[test]
    fn a_client_certificate_failure_is_a_tls_stage_with_its_own_diagnosis() {
        // Texts captured from a real TLS listener that requires a client certificate
        // (`crates/ap-es/tests/mtls.rs`).
        for (text, with_cert, code) in [
            (
                "request failed: received fatal alert: CertificateRequired",
                false,
                "client_cert_required",
            ),
            (
                "request failed: received fatal alert: CertificateRequired",
                true,
                "client_cert_rejected",
            ),
            (
                "request failed: received fatal alert: UnknownCA",
                true,
                "client_cert_rejected",
            ),
            (
                "request failed: received fatal alert: BadCertificate",
                true,
                "client_cert_rejected",
            ),
            (
                "request failed: received fatal alert: BadCertificate",
                false,
                "client_cert_required",
            ),
            (
                "request failed: received fatal alert: CertificateExpired",
                true,
                "client_cert_expired",
            ),
            (
                "connection failed: received fatal alert: CertificateRequired",
                false,
                "client_cert_required",
            ),
        ] {
            let facts = Facts {
                insecure_allowed: true,
                client_cert: with_cert,
                client_cert_problem: None,
            };
            let r = interpret_root(
                Err(EsError::Unavailable(text.to_owned())),
                true,
                false,
                false,
                &facts,
                Duration::from_millis(5),
            );
            assert_eq!(r.stages.len(), 4, "{text}");
            assert_eq!(r.stages[0].stage, ProbeStageId::Tls, "{text}");
            assert_eq!(r.stages[0].code, "tls_failed");
            let d = r.stages[0].diagnosis.as_ref().expect("a diagnosis");
            assert_eq!(d.primary.code, code, "{text} (client cert: {with_cert})");
        }
    }

    #[test]
    fn a_locally_found_date_problem_replaces_the_client_certificate_alert() {
        use crate::identity::CertDateProblem;
        for (problem, code, name) in [
            (
                CertDateProblem::Expired(1_614_816_000),
                "client_cert_expired",
                "not_after",
            ),
            (
                CertDateProblem::NotYetValid(1_614_816_000),
                "client_cert_not_yet_valid",
                "not_before",
            ),
        ] {
            for alert in ["UnknownCA", "BadCertificate", "CertificateExpired"] {
                let facts = Facts {
                    insecure_allowed: true,
                    client_cert: true,
                    client_cert_problem: Some(problem),
                };
                let text = format!("request failed: received fatal alert: {alert}");
                let d = client_cert_dates(diagnose_transport_with(&text, Some(true), true), &facts);
                assert_eq!(d.primary.code, code, "{alert}");
                assert!(
                    d.primary
                        .params
                        .iter()
                        .any(|p| p.name == name && p.value == "2021-03-04 00:00:00 UTC"),
                    "{alert}"
                );
            }
        }
        // Without a problem, or for an unrelated failure, nothing changes.
        let facts = Facts {
            insecure_allowed: true,
            client_cert: true,
            client_cert_problem: Some(CertDateProblem::Expired(0)),
        };
        let d = client_cert_dates(diagnose_transport("connection refused", Some(true)), &facts);
        assert_ne!(d.primary.code, "client_cert_expired");
    }

    #[test]
    fn the_tls_stage_notes_that_a_client_certificate_was_presented() {
        let facts = Facts {
            insecure_allowed: true,
            client_cert: true,
            client_cert_problem: None,
        };
        let reply = ProbeReply {
            status: 200,
            body: br#"{"cluster_name":"c","version":{"number":"8.15.0"}}"#.to_vec(),
            truncated: false,
            elastic_product: true,
        };
        let r = interpret_root(Ok(reply), true, false, false, &facts, Duration::ZERO);
        let tls = &r.stages[0];
        assert_eq!(tls.code, "tls_ok");
        assert!(
            tls.params
                .iter()
                .any(|p| p.name == "client_cert" && p.value == "true")
        );
        // No client certificate: no such note.
        let reply = ProbeReply {
            status: 200,
            body: br#"{"cluster_name":"c","version":{"number":"8.15.0"}}"#.to_vec(),
            truncated: false,
            elastic_product: true,
        };
        let r = interpret_root(Ok(reply), true, false, false, &FACTS, Duration::ZERO);
        assert!(r.stages[0].params.is_empty());
    }
}
