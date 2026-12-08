//! The connection doctor's catalog (`docs/ARCHITECTURE.md` 5.42): it reads a failure to reach or use
//! Elasticsearch (an [`EsError`], or the classified transport failure of one stage of the
//! connection test) and says what most probably is wrong, with an honest certainty.
//!
//! The module is pure (error in, [`Diagnosis`] out; no I/O, no state), like the allocation advice
//! catalog (`allocadvice.rs`), whose pattern it copies: the code strings are here, the wording is in
//! the frontend (`web/src/lib/diagnosis.ts`), and the test `every_code_has_wording` keeps the two
//! in step. A failure whose text the catalog does not know is `unknown` (`U5`, "not in the
//! catalog"): the raw text stays visible and no advice is made up.
//!
//! # Uncertainty
//!
//! - `U1` Confirmed: the observation names the cause (the connection was refused, the certificate
//!   is not trusted, Elasticsearch said "missing authentication credentials").
//! - `U2` Very likely: the signature was captured live and one cause dominates, but it is not
//!   proven (an https request that gets an answer which is not TLS almost surely meets a plain
//!   http port).
//! - `U3` Likely: the signature was captured live but several causes fit, or the text comes from
//!   the documentation and was never captured live.
//! - `U4` Possible: inferred from more than the text says.
//! - `U5` Guess: not in the catalog.
//!
//! Every entry carries `seen_live`. A text known only from the documentation (`seen_live = false`)
//! is never rated better than `U3`: [`TABLE`] is the only place a level is chosen and the
//! constructor enforces that.
//!
//! What the catalog was built from: the transport texts and the 401 texts of
//! `fixtures/connection/` were captured on a live Elasticsearch 8.19.12 and 9.3.4 (and local
//! listeners for the wrong-scheme cases); `no_shard_available_action_exception` and the restart
//! behavior (connection reset for about twelve seconds, then one 401, then 200) were captured the
//! same day. `master_not_discovered_exception`, `cluster_block_exception`, the rejection and
//! circuit breaker errors, and the proxy statuses come from the documentation.

use ap_api::{AdviceParam, Diagnosis, DiagnosisCause, Uncertainty};

use crate::error::{BodyShape, EsError, EsFailure};

/// Every cause code the catalog can emit, for the test that checks the frontend has wording for
/// each. `unknown` is the `U5` code of a failure that is not in the catalog.
pub const CODES: &[&str] = &[
    "refused",
    "refused_bind",
    "dns_not_found",
    "dns_vpn",
    "dns_temporary",
    "tcp_timeout",
    "timeout",
    "timeout_overloaded",
    "unreachable",
    "tls_untrusted",
    "tls_hostname",
    "tls_expired",
    "https_to_http",
    "empty_reply",
    "connection_reset",
    "body_broke",
    "gateway_bad",
    "gateway_unavailable",
    "gateway_timeout",
    "master_not_discovered",
    "cluster_block_no_master",
    "cluster_block_not_recovered",
    "disk_flood_block",
    "no_shard_available",
    "search_all_failed",
    "cluster_event_timeout",
    "rejected_execution",
    "circuit_breaking",
    "rate_limited",
    "redirect",
    "auth_missing",
    "auth_rejected",
    "auth_after_restart",
    "security_other",
    "forbidden_privilege",
    "forbidden_ror",
    "forbidden_front",
    "unauthorized_front",
    "not_elasticsearch",
    "unknown",
];

use Uncertainty::{U1, U2, U3, U4, U5};

/// `(code, the level of the cause when its signature matches, seen on a live cluster)`. The one
/// place where a level is chosen; see the module docs.
const TABLE: &[(&str, Uncertainty, bool)] = &[
    // Transport.
    ("refused", U1, true),
    ("refused_bind", U4, false),
    ("dns_not_found", U1, true),
    ("dns_vpn", U4, false),
    ("dns_temporary", U3, false),
    ("tcp_timeout", U2, true),
    ("timeout", U3, true),
    ("timeout_overloaded", U4, false),
    ("unreachable", U4, false),
    ("tls_untrusted", U1, true),
    ("tls_hostname", U3, false),
    ("tls_expired", U3, false),
    ("https_to_http", U2, true),
    ("empty_reply", U3, true),
    ("connection_reset", U3, true),
    ("body_broke", U4, false),
    // Proxies and gateways (the body is not Elasticsearch's).
    ("gateway_bad", U3, false),
    ("gateway_unavailable", U3, false),
    ("gateway_timeout", U3, false),
    ("redirect", U3, false),
    ("rate_limited", U4, false),
    ("forbidden_front", U4, false),
    ("unauthorized_front", U3, false),
    ("not_elasticsearch", U4, false),
    // Elasticsearch's own errors.
    ("master_not_discovered", U3, false),
    ("cluster_block_no_master", U3, false),
    ("cluster_block_not_recovered", U3, false),
    ("disk_flood_block", U3, false),
    ("no_shard_available", U1, true),
    ("search_all_failed", U3, false),
    ("cluster_event_timeout", U3, false),
    ("rejected_execution", U3, false),
    ("circuit_breaking", U3, false),
    // Security.
    ("auth_missing", U1, true),
    ("auth_rejected", U1, true),
    ("auth_after_restart", U4, true),
    ("security_other", U4, false),
    ("forbidden_privilege", U1, true),
    ("forbidden_ror", U3, false),
    // Not in the catalog.
    ("unknown", U5, false),
];

/// The entry of `code` at its own level (or at `level` where the context makes it more or less
/// certain). A cause that was never seen live is never better than `U3`, whatever is asked.
fn build(
    code: &'static str,
    level: Option<Uncertainty>,
    params: Vec<AdviceParam>,
) -> DiagnosisCause {
    let (base, seen_live) = TABLE
        .iter()
        .find(|(c, _, _)| *c == code)
        .map_or((U5, false), |(_, level, live)| (*level, *live));
    let mut uncertainty = level.unwrap_or(base);
    if !seen_live && uncertainty < U3 {
        uncertainty = U3;
    }
    DiagnosisCause {
        code: code.to_owned(),
        uncertainty,
        seen_live,
        params,
    }
}

fn cause(code: &'static str) -> DiagnosisCause {
    build(code, None, Vec::new())
}

fn cause_with(code: &'static str, params: Vec<AdviceParam>) -> DiagnosisCause {
    build(code, None, params)
}

fn param(name: &str, value: impl Into<String>) -> AdviceParam {
    AdviceParam {
        name: name.to_owned(),
        value: value.into(),
    }
}

fn one(primary: DiagnosisCause) -> Diagnosis {
    Diagnosis {
        primary,
        also_possible: Vec::new(),
    }
}

fn with_also(primary: DiagnosisCause, also: Vec<DiagnosisCause>) -> Diagnosis {
    Diagnosis {
        primary,
        also_possible: also,
    }
}

/// The diagnosis of a failure that is not in the catalog: the raw text stays visible where the
/// error is shown, so this carries no advice.
pub fn unknown() -> Diagnosis {
    one(cause("unknown"))
}

// ---------------------------------------------------------------- transport failures

/// What a transport failure (the text of [`EsError::Unavailable`], or the error of one stage of
/// the connection test) says went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Nothing accepts connections at the address and port.
    Refused,
    /// The host name does not resolve.
    Dns,
    /// The name server did not answer (a temporary failure).
    DnsTemporary,
    /// No answer within the time limit.
    Timeout,
    /// The network or the host cannot be reached at all.
    Unreachable,
    /// The server certificate is not signed by a trusted authority.
    TlsUntrusted,
    /// The certificate is for another host name.
    TlsHostname,
    /// The certificate has expired (or is not valid yet).
    TlsExpired,
    /// An https request met a server that does not speak TLS.
    HttpsToHttp,
    /// The connection was closed before an answer came (typically http sent to a TLS port).
    EmptyReply,
    /// The other side reset the connection.
    Reset,
    /// The connection broke while the answer was being read.
    BodyBroke,
    Other,
}

/// Classifies a transport failure by its text. The texts were captured live (see
/// `fixtures/connection/transport_texts.txt`); the TLS variants for a wrong host name and an
/// expired certificate, the OS texts of an unreachable network, and the Linux wording of an
/// untrusted CA (`UnknownIssuer`) come from the libraries' documentation.
pub fn classify_transport(message: &str) -> Transport {
    let m = message.to_ascii_lowercase();
    if m.starts_with("connection broke while reading the response") {
        return Transport::BodyBroke;
    }
    if m.contains("temporary failure in name resolution") {
        return Transport::DnsTemporary;
    }
    if m.contains("failed to lookup address information")
        || m.contains("dns error")
        || m.contains("name or service not known")
        || m.contains("nodename nor servname")
        || m.contains("no such host")
    {
        return Transport::Dns;
    }
    if m.contains("invalid peer certificate") || m.contains("certificate") {
        if m.contains("notvalidforname")
            || m.contains("not valid for name")
            || m.contains("hostname mismatch")
        {
            return Transport::TlsHostname;
        }
        if m.contains("expired") || m.contains("notvalidyet") || m.contains("not yet valid") {
            return Transport::TlsExpired;
        }
        if m.contains("unknownissuer")
            || m.contains("unknown issuer")
            || m.contains("unknownca")
            || m.contains("not trusted")
            || m.contains("self signed")
            || m.contains("self-signed")
            || m.contains("untrusted")
            || m.contains("unable to get local issuer")
        {
            return Transport::TlsUntrusted;
        }
        return Transport::Other;
    }
    if m.contains("connection refused") {
        return Transport::Refused;
    }
    if m.contains("network is unreachable")
        || m.contains("no route to host")
        || m.contains("host is unreachable")
    {
        return Transport::Unreachable;
    }
    if m.contains("timed out") || m.contains("timeout") {
        return Transport::Timeout;
    }
    if m.contains("invalidcontenttype")
        || m.contains("received corrupt message")
        || m.contains("wrong version number")
    {
        return Transport::HttpsToHttp;
    }
    if m.contains("connection closed before message completed") || m.contains("empty reply") {
        return Transport::EmptyReply;
    }
    if m.contains("connection reset")
        || m.contains("broken pipe")
        || m.contains("connection aborted")
    {
        return Transport::Reset;
    }
    Transport::Other
}

/// What went wrong at the TCP stage of the connection test, from the operating system's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TcpFailure {
    Refused,
    TimedOut,
    Unreachable,
    Other,
}

/// The diagnosis of a failure to open a TCP connection. The stage isolates the cause, so a
/// refusal or a silence is as certain as the observation.
pub fn diagnose_tcp(failure: TcpFailure) -> Diagnosis {
    match failure {
        TcpFailure::Refused => with_also(cause("refused"), vec![cause("refused_bind")]),
        TcpFailure::TimedOut => one(cause("tcp_timeout")),
        TcpFailure::Unreachable => one(cause("unreachable")),
        TcpFailure::Other => unknown(),
    }
}

/// The diagnosis of a host name that does not resolve (`message` is the resolver's error text, or
/// empty when the lookup did not finish in time).
pub fn diagnose_dns(message: &str) -> Diagnosis {
    match classify_transport(message) {
        Transport::DnsTemporary => one(cause("dns_temporary")),
        Transport::Dns => with_also(cause("dns_not_found"), vec![cause("dns_vpn")]),
        // The lookup did not finish in time, or the resolver said something else.
        _ if message.is_empty() => one(cause("dns_temporary")),
        _ => unknown(),
    }
}

/// The diagnosis of a transport failure of an ordinary request, from its text. `https` is the
/// scheme of the cluster address when the caller knows it: an `http` address that is closed on
/// without an answer is probably a TLS port, so the certainty rises.
pub fn diagnose_transport(message: &str, https: Option<bool>) -> Diagnosis {
    match classify_transport(message) {
        Transport::Refused => with_also(cause("refused"), vec![cause("refused_bind")]),
        Transport::Dns => with_also(cause("dns_not_found"), vec![cause("dns_vpn")]),
        Transport::DnsTemporary => one(cause("dns_temporary")),
        Transport::Timeout => with_also(cause("timeout"), vec![cause("timeout_overloaded")]),
        Transport::Unreachable => one(cause("unreachable")),
        Transport::TlsUntrusted => one(cause("tls_untrusted")),
        Transport::TlsHostname => one(cause("tls_hostname")),
        Transport::TlsExpired => one(cause("tls_expired")),
        Transport::HttpsToHttp => one(cause("https_to_http")),
        Transport::EmptyReply => {
            let primary = if https == Some(false) {
                build("empty_reply", Some(U2), Vec::new())
            } else {
                cause("empty_reply")
            };
            with_also(primary, vec![cause("connection_reset")])
        }
        Transport::Reset => one(cause("connection_reset")),
        Transport::BodyBroke => one(cause("body_broke")),
        Transport::Other => unknown(),
    }
}

// ---------------------------------------------------------------- answers of Elasticsearch (or of what is in front of it)

/// The action name in `action [cluster:monitor/health] is unauthorized ...`.
fn action_of(reason: &str) -> Option<String> {
    let at = reason.find("action [")? + "action [".len();
    let len = reason[at..].find(']')?;
    let action = reason[at..at + len].trim();
    (!action.is_empty()).then(|| action.to_owned())
}

fn status_param(f: &EsFailure) -> AdviceParam {
    param("status", f.status.to_string())
}

/// The diagnosis of a non-2xx answer, or `None` for an error that is not in the family of
/// connection and availability failures (a 400 for a bad query, a 404 for a missing index).
pub fn diagnose_failure(f: &EsFailure) -> Option<Diagnosis> {
    let status = f.status;
    if (300..400).contains(&status) {
        return Some(one(cause_with("redirect", vec![status_param(f)])));
    }
    let reason = f.reason.as_deref().unwrap_or("");
    let lower = reason.to_ascii_lowercase();
    let es_shaped = f.kind.is_some() || f.reason.is_some();
    if !es_shaped {
        return diagnose_foreign(f);
    }
    let kind = f.kind.as_deref().unwrap_or("");
    let by_type = match kind {
        "master_not_discovered_exception" => Some(with_also(
            cause("master_not_discovered"),
            vec![cause("cluster_block_no_master")],
        )),
        "cluster_block_exception" => Some(cluster_block(&lower)),
        "no_shard_available_action_exception" => Some(one(cause("no_shard_available"))),
        "search_phase_execution_exception"
            if lower.contains("all shards failed") && status >= 500 =>
        {
            Some(one(cause("search_all_failed")))
        }
        "process_cluster_event_timeout_exception" => Some(one(cause("cluster_event_timeout"))),
        "es_rejected_execution_exception" => Some(one(cause("rejected_execution"))),
        "circuit_breaking_exception" => Some(one(cause("circuit_breaking"))),
        _ => None,
    };
    if by_type.is_some() {
        return by_type;
    }
    match status {
        401 => Some(unauthorized(kind, &lower)),
        403 => Some(forbidden(f, kind, &lower, reason)),
        429 => Some(one(cause_with("rate_limited", vec![status_param(f)]))),
        s if s >= 500 => Some(unknown()),
        _ => None,
    }
}

fn cluster_block(lower: &str) -> Diagnosis {
    if lower.contains("state not recovered") {
        with_also(
            cause("cluster_block_not_recovered"),
            vec![cause("master_not_discovered")],
        )
    } else if lower.contains("no master") {
        with_also(
            cause("cluster_block_no_master"),
            vec![cause("master_not_discovered")],
        )
    } else if lower.contains("read-only-allow-delete")
        || lower.contains("flood-stage")
        || lower.contains("flood stage")
        || lower.contains("disk usage exceeded")
    {
        one(cause("disk_flood_block"))
    } else {
        unknown()
    }
}

fn unauthorized(kind: &str, lower: &str) -> Diagnosis {
    if kind == "forbidden_response" || lower.contains("readonlyrest") {
        // ReadonlyREST 1.59 refuses an action no rule allows with 401: the body does not tell a
        // refusal from a wrong password.
        with_also(
            cause("forbidden_ror"),
            vec![build("auth_rejected", Some(U4), Vec::new())],
        )
    } else if lower.contains("missing authentication credentials") {
        one(cause("auth_missing"))
    } else if lower.contains("unable to authenticate") {
        with_also(cause("auth_rejected"), vec![cause("auth_after_restart")])
    } else if kind == "security_exception" {
        one(cause("security_other"))
    } else {
        one(cause("unknown"))
    }
}

fn forbidden(f: &EsFailure, kind: &str, lower: &str, reason: &str) -> Diagnosis {
    if kind == "forbidden_response" || lower.contains("readonlyrest") {
        return with_also(
            cause("forbidden_ror"),
            vec![build("auth_rejected", Some(U4), Vec::new())],
        );
    }
    if kind == "security_exception" && lower.contains("is unauthorized for") {
        let mut params = Vec::new();
        if let Some(p) = &f.privilege {
            params.push(param("privilege", p.clone()));
        }
        if let Some(a) = action_of(reason) {
            params.push(param("action", a));
        }
        return one(cause_with("forbidden_privilege", params));
    }
    if kind == "security_exception" {
        return one(cause("security_other"));
    }
    one(cause("unknown"))
}

/// An answer whose body is not Elasticsearch's error envelope: an HTML page, an empty body, or
/// plain text, which is what a proxy, a load balancer, or a web server that is not Elasticsearch
/// sends.
fn diagnose_foreign(f: &EsFailure) -> Option<Diagnosis> {
    let body = param("body", f.shape.name());
    match f.status {
        401 => Some(one(cause_with("unauthorized_front", vec![body]))),
        403 => Some(one(cause_with("forbidden_front", vec![body]))),
        429 => Some(one(cause_with("rate_limited", vec![status_param(f), body]))),
        502 => Some(one(cause_with("gateway_bad", vec![body]))),
        503 => Some(one(cause_with("gateway_unavailable", vec![body]))),
        504 => Some(one(cause_with("gateway_timeout", vec![body]))),
        404 if f.shape != BodyShape::Json => Some(one(cause_with(
            "not_elasticsearch",
            vec![status_param(f), body],
        ))),
        s if s >= 500 => Some(unknown()),
        _ => None,
    }
}

/// The diagnosis of an answer that was 2xx but is not what Elasticsearch answers.
pub fn diagnose_not_elasticsearch() -> Diagnosis {
    one(cause("not_elasticsearch"))
}

/// The diagnosis of an [`EsError`], or `None` when the error is not in the family the doctor
/// covers (a bad request, a missing index, a conflict, a configuration error).
pub fn diagnose(error: &EsError) -> Option<Diagnosis> {
    match error {
        EsError::Unavailable(message) => Some(diagnose_transport(message, None)),
        EsError::Invalid(message) => {
            // `serde_json` says "expected value" for an HTML page and "missing field" for JSON of
            // another shape; other `Invalid` texts (a body that is too large, a bad gzip) are the
            // application's own.
            let m = message.to_ascii_lowercase();
            (m.starts_with("expected value") || m.contains("missing field"))
                .then(diagnose_not_elasticsearch)
        }
        EsError::Config(_) => None,
        EsError::NotFound(f) | EsError::Conflict(f) => {
            (f.kind.is_none() && f.reason.is_none() && f.shape != BodyShape::Json)
                .then(|| diagnose_foreign(f))
                .flatten()
        }
        EsError::Unauthorized(f) | EsError::Forbidden(f) | EsError::Es(f) => diagnose_failure(f),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(status: u16, body: &str) -> EsFailure {
        match EsError::from_response(status, body.as_bytes()) {
            EsError::Unauthorized(f)
            | EsError::Forbidden(f)
            | EsError::NotFound(f)
            | EsError::Conflict(f)
            | EsError::Es(f) => f,
            other => panic!("not a failure: {other:?}"),
        }
    }

    fn diag(status: u16, body: &str) -> Diagnosis {
        diagnose_failure(&failure(status, body)).expect("a diagnosis")
    }

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/fixtures/connection/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap_or_else(|e| panic!("fixture {name}: {e}"))
    }

    fn es(kind: &str, reason: &str, status: u16) -> String {
        serde_json::json!({
            "error": {"root_cause": [{"type": kind, "reason": reason}], "type": kind, "reason": reason},
            "status": status
        })
        .to_string()
    }

    #[test]
    fn every_code_has_wording() {
        let ts = include_str!("../../../web/src/lib/diagnosis.ts");
        for code in CODES {
            assert!(
                ts.contains(&format!("  {code}: {{")),
                "web/src/lib/diagnosis.ts has no wording entry `{code}`"
            );
        }
    }

    #[test]
    fn the_table_and_the_code_list_agree() {
        let table: Vec<&str> = TABLE.iter().map(|(c, _, _)| *c).collect();
        let mut sorted = table.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), table.len(), "a code is in TABLE twice");
        let mut codes: Vec<&str> = CODES.to_vec();
        codes.sort_unstable();
        assert_eq!(codes, sorted, "CODES and TABLE differ");
        assert!(
            CODES.len() <= 45,
            "the catalog stays small: {}",
            CODES.len()
        );
    }

    #[test]
    fn a_cause_never_seen_live_is_never_better_than_u3() {
        for (code, level, seen_live) in TABLE {
            if !seen_live {
                assert!(*level >= U3, "{code} is documentation only, so U3 at best");
            }
            // The constructor enforces it even when a caller asks for more.
            let c = build(code, Some(U1), Vec::new());
            if !seen_live {
                assert!(c.uncertainty >= U3, "{code}");
            }
            assert_eq!(c.seen_live, *seen_live, "{code}");
        }
        // Only the unknown entry is a guess.
        assert_eq!(cause("unknown").uncertainty, U5);
        for (code, level, _) in TABLE {
            assert!(
                (*code == "unknown") == (*level == U5),
                "{code} is the only U5 entry"
            );
        }
    }

    #[test]
    fn the_levels_of_the_live_entries_are_the_ones_the_captures_justify() {
        // Captured live: curl exit codes 7, 6, 35, 52, 28, 60, the 401 texts, the 403 privilege
        // list, the restart behavior, `no_shard_available_action_exception`.
        for (code, level) in [
            ("refused", U1),
            ("dns_not_found", U1),
            ("tls_untrusted", U1),
            ("https_to_http", U2),
            ("empty_reply", U3),
            ("connection_reset", U3),
            ("timeout", U3),
            ("tcp_timeout", U2),
            ("auth_missing", U1),
            ("auth_rejected", U1),
            ("auth_after_restart", U4),
            ("forbidden_privilege", U1),
            ("no_shard_available", U1),
        ] {
            let c = cause(code);
            assert!(c.seen_live, "{code}");
            assert_eq!(c.uncertainty, level, "{code}");
        }
        // Known only from the documentation.
        for code in [
            "master_not_discovered",
            "cluster_block_no_master",
            "cluster_block_not_recovered",
            "gateway_bad",
            "gateway_unavailable",
            "gateway_timeout",
            "rejected_execution",
            "circuit_breaking",
            "cluster_event_timeout",
            "tls_hostname",
            "tls_expired",
        ] {
            let c = cause(code);
            assert!(!c.seen_live, "{code}");
            assert!(c.uncertainty >= U3, "{code}");
        }
    }

    #[test]
    fn the_captured_transport_texts_are_classified() {
        let mut seen = 0;
        for line in fixture("transport_texts.txt").lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let mut parts = line.splitn(3, " | ");
            let expected = parts.next().unwrap();
            let label = parts.next().unwrap();
            let message = parts.next().unwrap();
            let got = format!("{:?}", classify_transport(message));
            assert_eq!(got, expected, "{label}: {message}");
            seen += 1;
        }
        assert!(seen >= 10, "{seen}");
    }

    #[test]
    fn transport_texts_map_to_causes_with_their_levels() {
        let d = diagnose_transport("connection failed: Connection refused (os error 61)", None);
        assert_eq!(
            (d.primary.code.as_str(), d.primary.uncertainty),
            ("refused", U1)
        );
        assert_eq!(d.also_possible[0].code, "refused_bind");
        let d = diagnose_transport("request timed out", None);
        assert_eq!(
            (d.primary.code.as_str(), d.primary.uncertainty),
            ("timeout", U3)
        );
        assert_eq!(d.also_possible[0].code, "timeout_overloaded");
        assert_eq!(d.also_possible[0].uncertainty, U4);
        // Linux wording of the untrusted CA.
        let d = diagnose_transport(
            "connection failed: invalid peer certificate: UnknownIssuer",
            None,
        );
        assert_eq!(d.primary.code, "tls_untrusted");
        let d = diagnose_transport(
            "connection failed: invalid peer certificate: NotValidForName",
            None,
        );
        assert_eq!(
            (d.primary.code.as_str(), d.primary.seen_live),
            ("tls_hostname", false)
        );
        let d = diagnose_transport("connection failed: invalid peer certificate: Expired", None);
        assert_eq!(d.primary.code, "tls_expired");
        let d = diagnose_transport(
            "connection failed: Network is unreachable (os error 51)",
            None,
        );
        assert_eq!(d.primary.code, "unreachable");
        let d = diagnose_transport("connection broke while reading the response: x", None);
        assert_eq!(d.primary.code, "body_broke");
        // The scheme raises the certainty of an empty reply.
        let text = "request failed: connection closed before message completed";
        let d = diagnose_transport(text, None);
        assert_eq!(
            (d.primary.code.as_str(), d.primary.uncertainty),
            ("empty_reply", U3)
        );
        let d = diagnose_transport(text, Some(false));
        assert_eq!(d.primary.uncertainty, U2);
        assert_eq!(d.also_possible[0].code, "connection_reset");
    }

    #[test]
    fn an_unknown_transport_text_is_u5_and_gives_no_advice() {
        let d = diagnose_transport("request failed: something nobody has seen", None);
        assert_eq!(d.primary.code, "unknown");
        assert_eq!(d.primary.uncertainty, U5);
        assert!(d.primary.params.is_empty() && d.also_possible.is_empty());
        // A TLS failure with an unlisted detail is not guessed either.
        let d = diagnose_transport(
            "connection failed: invalid peer certificate: BadSignature",
            None,
        );
        assert_eq!(d.primary.code, "unknown");
    }

    #[test]
    fn the_captured_401_texts() {
        for name in ["es8_401_missing.json", "es9_401_missing.json"] {
            let d = diag(401, &fixture(name));
            assert_eq!(
                (d.primary.code.as_str(), d.primary.uncertainty),
                ("auth_missing", U1),
                "{name}"
            );
            assert!(d.primary.seen_live);
        }
        for name in ["es8_401_unable.json", "es9_401_unable.json"] {
            let d = diag(401, &fixture(name));
            assert_eq!(
                (d.primary.code.as_str(), d.primary.uncertainty),
                ("auth_rejected", U1),
                "{name}"
            );
            // The one 401 that follows a restart reads the same.
            assert_eq!(d.also_possible[0].code, "auth_after_restart");
            assert_eq!(d.also_possible[0].uncertainty, U4);
        }
    }

    #[test]
    fn the_captured_403_names_the_privilege_and_the_action() {
        let d = diag(403, &fixture("es8_403_privilege.json"));
        assert_eq!(d.primary.code, "forbidden_privilege");
        assert_eq!(d.primary.uncertainty, U1);
        let get = |n: &str| {
            d.primary
                .params
                .iter()
                .find(|p| p.name == n)
                .map(|p| p.value.clone())
        };
        assert_eq!(get("privilege").as_deref(), Some("monitor,manage,all"));
        assert_eq!(get("action").as_deref(), Some("cluster:monitor/health"));
    }

    #[test]
    fn es_native_503_bodies() {
        let d = diag(503, &es("master_not_discovered_exception", "null", 503));
        assert_eq!(d.primary.code, "master_not_discovered");
        assert!(!d.primary.seen_live && d.primary.uncertainty >= U3);
        assert_eq!(d.also_possible[0].code, "cluster_block_no_master");
        let d = diag(
            503,
            &es(
                "cluster_block_exception",
                "blocked by: [SERVICE_UNAVAILABLE/1/state not recovered / initialized];",
                503,
            ),
        );
        assert_eq!(d.primary.code, "cluster_block_not_recovered");
        let d = diag(
            503,
            &es(
                "cluster_block_exception",
                "blocked by: [SERVICE_UNAVAILABLE/2/no master];",
                503,
            ),
        );
        assert_eq!(d.primary.code, "cluster_block_no_master");
        let d = diag(
            429,
            &es(
                "cluster_block_exception",
                "index [x] blocked by: [TOO_MANY_REQUESTS/12/disk usage exceeded flood-stage watermark, index has read-only-allow-delete block];",
                429,
            ),
        );
        assert_eq!(d.primary.code, "disk_flood_block");
        let d = diag(
            503,
            &es(
                "no_shard_available_action_exception",
                "[idx][0] no shard available",
                503,
            ),
        );
        assert_eq!(
            (d.primary.code.as_str(), d.primary.uncertainty),
            ("no_shard_available", U1)
        );
        assert!(d.primary.seen_live);
        let d = diag(
            503,
            &es("search_phase_execution_exception", "all shards failed", 503),
        );
        assert_eq!(d.primary.code, "search_all_failed");
        // A 400 search error with the same type is the user's query, not an outage.
        assert!(
            diagnose_failure(&failure(
                400,
                &es("search_phase_execution_exception", "all shards failed", 400)
            ))
            .is_none()
        );
        let d = diag(
            503,
            &es(
                "process_cluster_event_timeout_exception",
                "failed to process cluster event (put-mapping) within 30s",
                503,
            ),
        );
        assert_eq!(d.primary.code, "cluster_event_timeout");
        let d = diag(
            429,
            &es(
                "es_rejected_execution_exception",
                "rejected execution of x on y",
                429,
            ),
        );
        assert_eq!(d.primary.code, "rejected_execution");
        let d = diag(
            429,
            &es("circuit_breaking_exception", "[parent] Data too large", 429),
        );
        assert_eq!(d.primary.code, "circuit_breaking");
    }

    #[test]
    fn proxy_and_gateway_answers_by_status_and_body_shape() {
        for (status, body, code, shape) in [
            (
                502,
                "<html><body>Bad Gateway</body></html>",
                "gateway_bad",
                "html",
            ),
            (
                503,
                "<!DOCTYPE html><title>503</title>",
                "gateway_unavailable",
                "html",
            ),
            (503, "", "gateway_unavailable", "empty"),
            (504, "Gateway Time-out", "gateway_timeout", "text"),
            (
                401,
                "<html>401 Authorization Required</html>",
                "unauthorized_front",
                "html",
            ),
            (403, "", "forbidden_front", "empty"),
            (429, "slow down", "rate_limited", "text"),
        ] {
            let d = diag(status, body);
            assert_eq!(d.primary.code, code, "{status} {body}");
            assert!(
                d.primary
                    .params
                    .iter()
                    .any(|p| p.name == "body" && p.value == shape),
                "{status} {body}: {:?}",
                d.primary.params
            );
            assert!(!d.primary.seen_live);
        }
        // A 404 from a web server that is not Elasticsearch: wrong address or path.
        let e = EsError::from_response(404, b"<html>Not Found</html>");
        assert_eq!(diagnose(&e).unwrap().primary.code, "not_elasticsearch");
        // A 404 from Elasticsearch is an ordinary missing resource.
        let e = EsError::from_response(
            404,
            es("index_not_found_exception", "no such index [x]", 404).as_bytes(),
        );
        assert!(diagnose(&e).is_none());
    }

    #[test]
    fn readonlyrest_and_security_variants() {
        let d = diag(
            403,
            &es(
                "forbidden_response",
                "Forbidden by ReadonlyREST plugin",
                403,
            ),
        );
        assert_eq!(d.primary.code, "forbidden_ror");
        assert_eq!(d.also_possible[0].code, "auth_rejected");
        assert_eq!(d.also_possible[0].uncertainty, U4);
        let d = diag(
            401,
            &es(
                "forbidden_response",
                "Forbidden by ReadonlyREST plugin",
                401,
            ),
        );
        // ReadonlyREST 1.59 refuses with 401 and cannot be told from a wrong password.
        assert_eq!(d.primary.code, "forbidden_ror");
        assert_eq!(d.also_possible[0].code, "auth_rejected");
        let d = diag(401, &es("security_exception", "token expired", 401));
        assert_eq!(d.primary.code, "security_other");
        let d = diag(
            403,
            &es(
                "security_exception",
                "current license is non-compliant for [security]",
                403,
            ),
        );
        assert_eq!(d.primary.code, "security_other");
    }

    #[test]
    fn redirects_are_named_with_their_status() {
        let e = EsError::from_response(302, b"");
        let d = diagnose(&e).unwrap();
        assert_eq!(d.primary.code, "redirect");
        assert_eq!(d.primary.params[0].value, "302");
    }

    #[test]
    fn unknown_server_errors_are_u5_and_ordinary_client_errors_are_left_alone() {
        let d = diag(500, &es("some_new_exception", "boom", 500));
        assert_eq!(d.primary.code, "unknown");
        assert_eq!(d.primary.uncertainty, U5);
        for status in [400u16, 404, 409] {
            let e = EsError::from_response(
                status,
                es("illegal_argument_exception", "bad", status).as_bytes(),
            );
            assert!(diagnose(&e).is_none(), "{status}");
        }
        assert!(diagnose(&EsError::Config("bad CA".into())).is_none());
        assert!(diagnose(&EsError::Invalid("response body too large".into())).is_none());
        assert_eq!(
            diagnose(&EsError::Invalid(
                "expected value at line 1 column 1".into()
            ))
            .unwrap()
            .primary
            .code,
            "not_elasticsearch"
        );
    }

    #[test]
    fn stage_diagnoses() {
        let d = diagnose_tcp(TcpFailure::Refused);
        assert_eq!(
            (d.primary.code.as_str(), d.primary.uncertainty),
            ("refused", U1)
        );
        let d = diagnose_tcp(TcpFailure::TimedOut);
        assert_eq!(
            (d.primary.code.as_str(), d.primary.uncertainty),
            ("tcp_timeout", U2)
        );
        let d = diagnose_tcp(TcpFailure::Unreachable);
        assert_eq!(d.primary.code, "unreachable");
        assert_eq!(diagnose_tcp(TcpFailure::Other).primary.code, "unknown");
        let d = diagnose_dns(
            "failed to lookup address information: nodename nor servname provided, or not known",
        );
        assert_eq!(d.primary.code, "dns_not_found");
        assert_eq!(d.also_possible[0].code, "dns_vpn");
        assert_eq!(diagnose_dns("").primary.code, "dns_temporary");
        assert_eq!(
            diagnose_dns(
                "failed to lookup address information: Temporary failure in name resolution"
            )
            .primary
            .code,
            "dns_temporary"
        );
    }

    #[test]
    fn a_diagnosis_never_holds_a_credential_a_url_or_a_header() {
        // Run every kind of input through the catalog and look at everything it returns.
        let mut all = vec![
            diagnose_transport(
                "connection failed: <cluster> user:pass@host https://x.example/y Authorization: Basic abc",
                None,
            ),
            diagnose_not_elasticsearch(),
            unknown(),
        ];
        all.push(diag(
            401,
            &es(
                "security_exception",
                "unable to authenticate user [alice] for REST request [/_cluster/health?pw=hunter2]",
                401,
            ),
        ));
        all.push(diag(403, &fixture("es8_403_privilege.json")));
        all.push(diag(
            503,
            "<html>https://secret.internal:9200/ Authorization: Basic abc</html>",
        ));
        for d in all {
            let text = serde_json::to_string(&d).unwrap().to_ascii_lowercase();
            for bad in [
                "hunter2",
                "alice",
                "authorization",
                "basic abc",
                "http://",
                "https://",
                "@host",
                "secret.internal",
            ] {
                assert!(!text.contains(bad), "{bad} in {text}");
            }
        }
    }
}
