//! Node detail: `_nodes/{name}/stats` and a small `_nodes/{name}` info subset
//! (`docs/ARCHITECTURE.md` 5.11).

use std::collections::BTreeMap;

use ap_api::{NodeInfo, NodeStats};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::client::{BasicAuth, EsClient};
use crate::detail::path_segment;
use crate::error::{EsError, EsFailure};
use crate::query::QueryError;

/// Stats that make up the node detail. `http` is reduced to two counters (ES 9 also lists every
/// open client connection) and the JVM memory to the heap numbers (no per-pool detail).
const STATS_FILTER: &str = "nodes.*.name,nodes.*.timestamp,\
nodes.*.jvm.uptime_in_millis,nodes.*.jvm.mem.heap_used_in_bytes,nodes.*.jvm.mem.heap_used_percent,\
nodes.*.jvm.mem.heap_committed_in_bytes,nodes.*.jvm.mem.heap_max_in_bytes,\
nodes.*.jvm.mem.non_heap_used_in_bytes,nodes.*.jvm.mem.non_heap_committed_in_bytes,\
nodes.*.jvm.gc,nodes.*.jvm.threads,\
nodes.*.os.cpu,nodes.*.os.mem,nodes.*.fs.total,\
nodes.*.process.open_file_descriptors,nodes.*.process.max_file_descriptors,nodes.*.process.cpu,\
nodes.*.thread_pool,\
nodes.*.indices.docs,nodes.*.indices.store,nodes.*.indices.indexing,nodes.*.indices.search,\
nodes.*.http.current_open,nodes.*.http.total_opened,nodes.*.breakers";

const INFO_FILTER: &str = "nodes.*.name,nodes.*.ip,nodes.*.host,nodes.*.transport_address,\
nodes.*.version,nodes.*.roles,nodes.*.attributes,\
nodes.*.os.name,nodes.*.os.pretty_name,nodes.*.os.arch,nodes.*.os.version,\
nodes.*.os.available_processors,nodes.*.os.allocated_processors,\
nodes.*.jvm.version,nodes.*.jvm.vm_name,nodes.*.jvm.vm_vendor,nodes.*.jvm.vm_version,\
nodes.*.jvm.using_bundled_jdk,nodes.*.jvm.start_time_in_millis,nodes.*.jvm.mem";

/// A concrete node name or id: no wildcards, lists, node filters (`master:true`) or the special
/// selectors `_all`, `_local`, `_master`, and nothing that could change the URL.
pub fn validate_node_name(name: &str) -> Result<(), QueryError> {
    let bad = |m: &str| Err(QueryError::BadRequest(format!("invalid node name: {m}")));
    if name.is_empty() {
        return bad("empty");
    }
    if name.len() > 255 {
        return bad("longer than 255 bytes");
    }
    if matches!(name, "_all" | "_local" | "_master") || name.starts_with("_only_") {
        return bad("special node selectors are not allowed");
    }
    if name
        .chars()
        .any(|c| c.is_control() || "*,:/?#\\\"<>|".contains(c))
    {
        return bad("wildcards, lists, filters and special characters are not allowed");
    }
    Ok(())
}

fn not_found(name: &str) -> EsError {
    EsError::NotFound(EsFailure {
        status: 404,
        kind: Some("node_not_found".to_owned()),
        reason: Some(format!("no such node [{name}]")),
        privilege: None,
        ..Default::default()
    })
}

/// Parses `{"nodes": {id: T}}` and returns the entry for `name` as `(id, T)`; 404 when ES matched
/// nothing. If several nodes matched, the one whose name or id equals `name` wins.
async fn one_node<T>(
    bytes: bytes::Bytes,
    name: &str,
    is_exact: impl Fn(&str, &T) -> bool + Send + 'static,
) -> Result<(String, T), EsError>
where
    T: DeserializeOwned + Send + 'static,
{
    #[derive(Deserialize)]
    struct Root<T> {
        #[serde(default = "BTreeMap::new")]
        nodes: BTreeMap<String, T>,
    }
    let parse = move || {
        serde_json::from_slice::<Root<T>>(&bytes)
            .map_err(|e| EsError::Invalid(format!("cannot parse response: {e}")))
    };
    // A node's stats are a few KB: parsed inline.
    let root = parse()?;
    let mut nodes: Vec<(String, T)> = root.nodes.into_iter().collect();
    if nodes.is_empty() {
        return Err(not_found(name));
    }
    let pos = nodes
        .iter()
        .position(|(id, v)| is_exact(id, v))
        .unwrap_or(0);
    Ok(nodes.swap_remove(pos))
}

/// `GET _nodes/{name}/stats` reduced with `filter_path`. 404 when no node matches.
pub async fn node_stats(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<NodeStats, EsError> {
    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(default)]
        name: String,
        #[serde(flatten)]
        stats: NodeStats,
    }
    let path = format!(
        "/_nodes/{}/stats?filter_path={}",
        path_segment(name),
        STATS_FILTER.replace('\n', "")
    );
    let bytes = client.get_bytes(auth, &path).await?;
    let want = name.to_owned();
    let (_, w): (String, Wrapper) = one_node(bytes, name, move |id, w: &Wrapper| {
        id == want || w.name == want
    })
    .await?;
    Ok(w.stats)
}

/// `GET _nodes/{name}/os,jvm` reduced with `filter_path`. 404 when no node matches.
pub async fn node_info(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<NodeInfo, EsError> {
    let path = format!(
        "/_nodes/{}/os,jvm?filter_path={}",
        path_segment(name),
        INFO_FILTER.replace('\n', "")
    );
    let bytes = client.get_bytes(auth, &path).await?;
    let want = name.to_owned();
    let (id, mut info): (String, NodeInfo) = one_node(bytes, name, move |id, i: &NodeInfo| {
        id == want || i.name == want
    })
    .await?;
    info.id = id;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_names() {
        for ok in [
            "node-1",
            "es-data-01.example.com",
            "_abcDEF-id",
            "my node",
            "k6qBhypIRaSEewKQSG-llA",
        ] {
            assert!(validate_node_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "_all",
            "_local",
            "_master",
            "_only_nodes",
            "a*",
            "a,b",
            "master:true",
            "a/b",
            "a?b",
            "a#b",
            "a\nb",
        ] {
            assert!(validate_node_name(bad).is_err(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn empty_match_is_not_found() {
        let err = one_node::<NodeInfo>(
            bytes::Bytes::from_static(b"{}"),
            "ghost",
            |_, _: &NodeInfo| false,
        )
        .await
        .expect_err("no nodes");
        assert!(matches!(err, EsError::NotFound(_)));
        let err = one_node::<NodeInfo>(
            bytes::Bytes::from_static(br#"{"nodes":{}}"#),
            "ghost",
            |_, _: &NodeInfo| false,
        )
        .await
        .expect_err("no nodes");
        assert!(matches!(err, EsError::NotFound(_)));
    }

    #[tokio::test]
    async fn exact_match_wins() {
        let body = br#"{"nodes":{"id1":{"name":"a"},"id2":{"name":"b"}}}"#;
        let (id, info) =
            one_node::<NodeInfo>(bytes::Bytes::from_static(body), "b", |id, i: &NodeInfo| {
                id == "b" || i.name == "b"
            })
            .await
            .expect("one");
        assert_eq!((id.as_str(), info.name.as_str()), ("id2", "b"));
    }

    #[test]
    fn filter_strings_have_no_whitespace() {
        assert!(!STATS_FILTER.contains(char::is_whitespace));
        assert!(!INFO_FILTER.contains(char::is_whitespace));
    }
}
