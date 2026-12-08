//! Types of the connection doctor (ARCHITECTURE 5.42): the diagnosis that can accompany an API
//! error (`ApiError::diagnosis`) and the staged "Test connection" request and answer. Types only,
//! no logic. The catalog that produces the diagnoses is `ap_es::diagnosis`; the wording lives in
//! the frontend (`web/src/lib/diagnosis.ts`), keyed by [`DiagnosisCause::code`].

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AdviceParam, Uncertainty};

/// One possible cause of a failure to reach or use Elasticsearch. Never carries credentials, URLs,
/// or headers: the `params` are numbers, Elasticsearch error types, and privilege names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DiagnosisCause.ts")]
pub struct DiagnosisCause {
    /// Cause code the frontend words (`refused`, `tls_untrusted`, `unknown`, ...).
    pub code: String,
    /// How sure the diagnosis is (`U1` confirmed ... `U5` guess; see [`Uncertainty`]).
    pub uncertainty: Uncertainty,
    /// False when the text this cause is recognized by was never captured on a live cluster (it
    /// comes from the documentation or is inferred), so the level is never better than `U3`.
    pub seen_live: bool,
    pub params: Vec<AdviceParam>,
}

/// The diagnosis of a failure: the most probable cause first, the others as "also possible".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Diagnosis.ts")]
pub struct Diagnosis {
    pub primary: DiagnosisCause,
    pub also_possible: Vec<DiagnosisCause>,
}

/// `POST /api/connection-test`: what to probe, and optionally an account to probe it with. Give
/// either `cluster` (a predefined cluster id, or `m.<token>`) or `url` (a typed address, checked
/// against the safeguards exactly like `POST /api/connect`).
#[derive(Clone, Deserialize, TS)]
#[ts(export, export_to = "ConnectionTestRequest.ts")]
pub struct ConnectionTestRequest {
    #[serde(default)]
    #[ts(optional)]
    pub cluster: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub url: Option<String>,
    /// With `url`: skip certificate verification (refused when the server forbids it).
    #[serde(default)]
    pub insecure: bool,
    /// With `url`: the name of a CA bundle declared in the server config.
    #[serde(default)]
    #[ts(optional)]
    pub ca_bundle: Option<String>,
    /// Optional account. Both or neither. Used for this one probe only and never echoed.
    #[serde(default)]
    #[ts(optional)]
    pub username: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub password: Option<String>,
}

// Never printed: the password must not reach logs.
impl std::fmt::Debug for ConnectionTestRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionTestRequest")
            .field("cluster", &self.cluster)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

/// The stages of a connection test, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "ProbeStageId.ts")]
pub enum ProbeStageId {
    /// The host name resolves.
    Dns,
    /// A TCP connection opens.
    Tcp,
    /// The TLS handshake succeeds and the certificate is accepted.
    Tls,
    /// Something answers HTTP the way a web server (not a proxy error page) does.
    Http,
    /// The account (or the absence of one) is accepted.
    Auth,
    /// The answer to `GET /` is Elasticsearch, of a supported version.
    Identity,
    /// A minimal read works: `GET _cluster/health?filter_path=status,cluster_name`.
    Health,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "ProbeStatus.ts")]
pub enum ProbeStatus {
    Ok,
    /// The stage worked but something is worth a look (certificate not checked, an unsupported
    /// version, a red cluster).
    Warn,
    Failed,
    /// Not run: an earlier stage failed, or it needs an account that was not given.
    Skipped,
}

/// One line of the connection test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ProbeStage.ts")]
pub struct ProbeStage {
    pub stage: ProbeStageId,
    pub status: ProbeStatus,
    /// Milliseconds the stage took (0 when it did not run).
    pub ms: u32,
    /// Outcome code the frontend words (`dns_ok`, `tcp_failed`, `needs_credentials`, ...).
    pub code: String,
    pub params: Vec<AdviceParam>,
    /// The diagnosis of a failed stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diagnosis: Option<Diagnosis>,
    /// What went wrong in the words of the system (the transport error or Elasticsearch's own
    /// reason), cut short and without the cluster's address. Only for a failed stage and never
    /// for an answer that did not come from Elasticsearch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub raw: Option<String>,
}

/// Answer of `POST /api/connection-test`: always 200 when the request itself was valid, whatever
/// the stages found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ConnectionTestResponse.ts")]
pub struct ConnectionTestResponse {
    pub stages: Vec<ProbeStage>,
    /// True when no stage failed (a skipped stage is not a failure).
    pub ok: bool,
    pub total_ms: u32,
    /// True when certificate verification was off for the probe.
    pub insecure: bool,
    /// True when an account was given and so the later stages could run.
    pub with_credentials: bool,
}
