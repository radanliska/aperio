use super::*;
use serde_json::json;

fn err<T: std::fmt::Debug>(r: Result<T, QueryError>) -> String {
    let QueryError::BadRequest(m) = r.expect_err("must be refused");
    m
}

fn answer() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "nightly": {
            "version": 3,
            "modified_date_millis": 1_000,
            "policy": {
                "name": "<nightly-{now/d}>",
                "schedule": "0 30 1 * * ?",
                "repository": "ap-fs",
                "config": {"indices": ["logs-*", "app"], "include_global_state": false},
                "retention": {"expire_after": "30d", "min_count": 5, "max_count": 50}
            },
            "last_success": {"snapshot_name": "nightly-1", "start_time": 4_000, "time": 5_000},
            "last_failure": {
                "snapshot_name": "nightly-0",
                "time": 2_000,
                "details": "{\"type\":\"snapshot_exception\",\"reason\":\"repository is read-only\"}"
            },
            "next_execution_millis": 9_000,
            "stats": {"policy": "nightly", "snapshots_taken": 7, "snapshots_failed": 1,
                      "snapshots_deleted": 2, "snapshot_deletion_failures": 0}
        },
        "adhoc": {
            "version": 1,
            "modified_date_millis": 500,
            "policy": {"name": "<adhoc-{now/d}>", "schedule": "0 0 * * * ?", "repository": "other"}
        },
        "weekly": {
            "version": 2,
            "modified_date_millis": 700,
            "policy": {"name": "<weekly-{now/d}>", "schedule": "0 0 3 ? * SUN", "repository": "ap-fs",
                       "retention": {"min_count": 2}},
            "next_execution_millis": 3_000,
            "in_progress": {"name": "weekly-x", "uuid": "u", "state": "STARTED", "start_time_millis": 1}
        }
    }))
    .unwrap()
}

fn table() -> SlmTable {
    parse_policies(&answer(), 123).unwrap()
}

fn names(w: &SlmPolicyWindow) -> Vec<&str> {
    w.rows.iter().map(|r| r.name.as_str()).collect()
}

fn query(sort: &str, dir: &str, q: &str) -> SlmPolicyQuery {
    SlmPolicyQuery {
        sort: Some(sort.to_owned()),
        dir: Some(dir.to_owned()),
        q: Some(q.to_owned()),
        ..SlmPolicyQuery::default()
    }
}

#[test]
fn a_policy_is_read_into_a_row() {
    let t = table();
    let w = t.window(&SlmPolicyQuery::default()).unwrap();
    assert_eq!(names(&w), ["adhoc", "nightly", "weekly"]);
    let n = &w.rows[1];
    assert_eq!(n.schedule, "0 30 1 * * ?");
    assert_eq!(n.snapshot_name, "<nightly-{now/d}>");
    assert_eq!(n.repository, "ap-fs");
    assert_eq!(n.indices, "logs-*, app");
    assert_eq!(n.include_global_state, Some(false));
    assert_eq!(n.retention, "30d, 5 to 50 snapshots");
    assert_eq!(n.expire_after_ms, Some(30 * 86_400_000));
    assert_eq!(n.last_success_time_ms, Some(5_000));
    assert_eq!(n.last_success_snapshot.as_deref(), Some("nightly-1"));
    assert_eq!(n.last_failure_time_ms, Some(2_000));
    assert_eq!(
        n.last_failure_message.as_deref(),
        Some("repository is read-only")
    );
    assert_eq!(n.next_run_time_ms, Some(9_000));
    assert_eq!(n.snapshots_taken, Some(7));
    assert_eq!(n.snapshots_failed, Some(1));
    assert_eq!(n.snapshots_deleted, Some(2));
    assert_eq!(n.deletion_failures, Some(0));
    // A policy without config, retention, or runs.
    let a = &w.rows[0];
    assert_eq!(a.indices, "*");
    assert_eq!(a.retention, "");
    assert_eq!(a.last_success_time_ms, None);
    assert_eq!(a.snapshots_taken, None);
    assert_eq!(w.rows[2].in_progress.as_deref(), Some("weekly-x"));
    assert_eq!(w.rows[2].retention, "at least 2 snapshots");
}

#[test]
fn no_policies_is_an_empty_table() {
    let t = parse_policies(b"{}", 1).unwrap();
    assert!(t.is_empty());
    assert_eq!(t.window(&SlmPolicyQuery::default()).unwrap().matched, 0);
    assert!(parse_policies(b"[", 1).is_err());
}

#[test]
fn a_plain_failure_text_and_a_long_one_are_kept_or_cut() {
    assert_eq!(failure_message("boom"), "boom");
    let long = "x".repeat(400);
    let cut = failure_message(&long);
    assert_eq!(cut.chars().count(), MESSAGE_CAP + 1);
    assert!(cut.ends_with('…'));
}

#[test]
fn every_column_sorts_and_missing_values_go_last() {
    let t = table();
    let order = |sort: &str, dir: &str| {
        let w = t.window(&query(sort, dir, "")).unwrap();
        names(&w)
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(order("name", "desc"), ["weekly", "nightly", "adhoc"]);
    assert_eq!(order("schedule", "asc"), ["adhoc", "weekly", "nightly"]);
    assert_eq!(order("repository", "asc"), ["nightly", "weekly", "adhoc"]);
    assert_eq!(order("indices", "asc"), ["adhoc", "weekly", "nightly"]);
    // Only nightly has a last success: it is first ascending and still first descending.
    assert_eq!(order("last_success", "asc")[0], "nightly");
    assert_eq!(order("last_success", "desc")[0], "nightly");
    assert_eq!(order("last_failure", "asc")[0], "nightly");
    assert_eq!(order("next_run", "asc"), ["weekly", "nightly", "adhoc"]);
    assert_eq!(order("next_run", "desc"), ["nightly", "weekly", "adhoc"]);
    assert_eq!(order("retention", "asc")[0], "nightly");
    assert_eq!(order("taken", "desc")[0], "nightly");
    assert_eq!(order("failed", "asc")[0], "nightly");
    assert_eq!(order("modified", "desc"), ["nightly", "weekly", "adhoc"]);
    assert_eq!(order("version", "asc"), ["adhoc", "weekly", "nightly"]);
    assert!(err(t.window(&query("nope", "asc", ""))).contains("unknown sort column"));
    assert!(err(t.window(&query("name", "up", ""))).contains("invalid dir"));
}

#[test]
fn the_filter_searches_every_column_and_pages() {
    let t = table();
    let hits = |q: &str| {
        let w = t.window(&query("name", "asc", q)).unwrap();
        names(&w)
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(hits("nightly"), ["nightly"]);
    assert_eq!(hits("other"), ["adhoc"]);
    assert_eq!(hits("read-only"), ["nightly"]);
    assert_eq!(hits("logs-*"), ["nightly"]);
    assert_eq!(hits("ap-fs"), ["nightly", "weekly"]);
    assert_eq!(hits("30d"), ["nightly"]);
    assert_eq!(hits("weekly-x"), ["weekly"]);
    assert!(hits("zzz").is_empty());
    let page = t
        .window(&SlmPolicyQuery {
            offset: Some(1),
            limit: Some(1),
            ..SlmPolicyQuery::default()
        })
        .unwrap();
    assert_eq!((page.total, page.matched, page.offset), (3, 3, 1));
    assert_eq!(names(&page), ["nightly"]);
    assert!(err(t.window(&query("name", "asc", "a\u{1}b"))).contains("control"));
}

#[test]
fn the_detail_returns_the_stored_policy() {
    let d = parse_policy_detail("nightly", &answer()).unwrap();
    assert_eq!(d.version, Some(3));
    assert_eq!(d.policy["schedule"], "0 30 1 * * ?");
    assert_eq!(d.policy["retention"]["max_count"], 50);
}

#[test]
fn stats_are_read_and_missing_figures_are_null() {
    let s = parse_stats(&json!({
        "retention_runs": 4, "retention_failed": 1, "retention_timed_out": 0,
        "retention_deletion_time_millis": 250, "total_snapshots_taken": 10,
        "total_snapshots_failed": 2, "total_snapshots_deleted": 6,
        "total_snapshot_deletion_failures": 1, "policy_stats": []
    }));
    assert_eq!(s.retention_runs, Some(4));
    assert_eq!(s.retention_deletion_time_ms, Some(250));
    assert_eq!(s.total_snapshot_deletion_failures, Some(1));
    assert_eq!(parse_stats(&json!({})).total_snapshots_taken, None);
}

#[test]
fn a_schedule_is_a_cron_of_six_or_seven_fields() {
    assert!(validate_schedule("0 30 1 * * ?").is_ok());
    assert!(validate_schedule("0 0 12 ? * MON-FRI 2030").is_ok());
    assert!(err(validate_schedule("")).contains("cron"));
    assert!(err(validate_schedule("0 30 1 * *")).contains("cron"));
    assert!(err(validate_schedule("0 0 0 0 0 0 0 0")).contains("cron"));
    assert!(err(validate_schedule("0 30 1 * * ?\u{1}")).contains("control"));
}

fn body() -> Value {
    json!({
        "schedule": "0 30 1 * * ?",
        "name": "<nightly-{now/d}>",
        "repository": "ap-fs",
        "config": {"indices": ["*"], "include_global_state": false, "partial": true},
        "retention": {"expire_after": "30d", "min_count": 5, "max_count": 50}
    })
}

#[test]
fn a_valid_body_passes_and_builds_the_call() {
    assert!(validate_policy_body(&body()).is_ok());
    let call = put_policy_call("nightly", body()).unwrap();
    assert_eq!(call.method, WriteMethod::Put);
    assert_eq!(call.path, "/_slm/policy/nightly");
    assert_eq!(call.body, Some(body()));
    // Only the required fields are enough.
    let mut min = body();
    min.as_object_mut().unwrap().remove("config");
    min.as_object_mut().unwrap().remove("retention");
    assert!(validate_policy_body(&min).is_ok());
    assert!(put_policy_call("a b", body()).is_err());
}

#[test]
fn a_bad_body_is_refused_with_the_reason() {
    let with = |f: &dyn Fn(&mut Value)| {
        let mut b = body();
        f(&mut b);
        err(validate_policy_body(&b))
    };
    assert!(err(validate_policy_body(&json!([]))).contains("JSON object"));
    assert!(with(&|b| b["extra"] = json!(1)).contains("unexpected field"));
    assert!(with(&|b| b["schedule"] = json!("daily")).contains("cron"));
    assert!(
        with(&|b| {
            b.as_object_mut().unwrap().remove("name");
        })
        .contains("name")
    );
    assert!(with(&|b| b["name"] = json!("Upper")).contains("lowercase"));
    assert!(with(&|b| b["repository"] = json!("")).contains("repository"));
    assert!(with(&|b| b["config"] = json!("x")).contains("config"));
    assert!(with(&|b| b["config"]["bogus"] = json!(1)).contains("unknown config field"));
    assert!(with(&|b| b["config"]["indices"] = json!([1])).contains("indices"));
    assert!(with(&|b| b["config"]["partial"] = json!("yes")).contains("partial"));
    assert!(with(&|b| b["retention"]["expire_after"] = json!("soon")).contains("expire_after"));
    assert!(with(&|b| b["retention"]["expire_after"] = json!("0d")).contains("expire_after"));
    assert!(with(&|b| b["retention"]["min_count"] = json!(0)).contains("min_count"));
    assert!(with(&|b| b["retention"]["max_count"] = json!(-1)).contains("max_count"));
    assert!(with(&|b| b["retention"]["min_count"] = json!(60)).contains("must not exceed"));
    assert!(with(&|b| b["retention"]["x"] = json!(1)).contains("unknown retention field"));
}

#[test]
fn the_other_calls_have_the_documented_shape() {
    let d = delete_policy_call("nightly").unwrap();
    assert_eq!(
        (d.method, d.path.as_str()),
        (WriteMethod::Delete, "/_slm/policy/nightly")
    );
    let e = execute_call("nightly").unwrap();
    assert_eq!(
        (e.method, e.path.as_str()),
        (WriteMethod::Post, "/_slm/policy/nightly/_execute")
    );
    assert_eq!(mode_call(true).path, "/_slm/start");
    assert_eq!(mode_call(false).path, "/_slm/stop");
    let r = retention_call();
    assert_eq!(
        (r.method, r.path.as_str()),
        (WriteMethod::Post, "/_slm/_execute_retention")
    );
    assert!(execute_call("_bad").is_err());
    assert!(delete_policy_call("").is_err());
}
