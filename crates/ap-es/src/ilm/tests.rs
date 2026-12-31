use super::*;
use serde_json::json;

fn err<T: std::fmt::Debug>(r: Result<T, QueryError>) -> String {
    let QueryError::BadRequest(m) = r.expect_err("must be refused");
    m
}

// ---- time ----

#[test]
fn iso_dates_become_epoch_milliseconds() {
    assert_eq!(iso_to_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(iso_to_ms("1970-01-01T00:00:01.5Z"), Some(1500));
    assert_eq!(
        iso_to_ms("2026-11-05T10:20:30.123Z"),
        Some(1_793_874_030_123)
    );
    // A numeric offset moves the instant, fractions are cut to milliseconds.
    assert_eq!(
        iso_to_ms("2026-11-05T12:20:30.123456+02:00"),
        iso_to_ms("2026-11-05T10:20:30.123Z")
    );
    assert_eq!(iso_to_ms("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
    for bad in [
        "",
        "yesterday",
        "2026-13-01T00:00:00Z",
        "2026-11-05",
        "2026-11-05T10:20Z",
        "2026-11-05T10:20:30.Z",
    ] {
        assert_eq!(iso_to_ms(bad), None, "{bad:?}");
    }
}

#[test]
fn modified_date_may_be_a_number_or_a_string() {
    assert_eq!(modified_ms(Some(&json!(1234))), Some(1234));
    assert_eq!(
        modified_ms(Some(&json!("1970-01-01T00:00:02Z"))),
        Some(2000)
    );
    assert_eq!(modified_ms(Some(&json!("1234"))), Some(1234));
    assert_eq!(modified_ms(Some(&json!(null))), None);
    assert_eq!(modified_ms(None), None);
}

// ---- names ----

#[test]
fn policy_names_are_checked_before_anything_is_sent() {
    for ok in [
        "logs",
        "ap-ilm-test",
        ".fleet-actions-results-ilm-policy",
        "30-days-default",
        "a@b",
        "Policy_1",
    ] {
        assert!(validate_policy_name(ok).is_ok(), "{ok:?}");
    }
    for bad in [
        "",
        "_x",
        "-x",
        "+x",
        "a b",
        "a,b",
        "a/b",
        "a\\b",
        "a*b",
        "a?b",
        "a#b",
        "a:b",
        "a%2fb",
        "tab\there",
        ".",
        "..",
    ] {
        assert!(validate_policy_name(bad).is_err(), "{bad:?}");
    }
    assert!(validate_policy_name(&"a".repeat(256)).is_err());
    assert!(validate_policy_name(&"a".repeat(255)).is_ok());
}

// ---- phase summary ----

#[test]
fn phases_come_in_run_order_with_their_actions_in_order() {
    let phases = json!({
        "delete": {"min_age": "30d", "actions": {"delete": {}}},
        "warm": {"min_age": "7d", "actions": {"forcemerge": {"max_num_segments": 1}, "set_priority": {"priority": 50}}},
        "hot": {"actions": {"set_priority": {"priority": 100}, "rollover": {"max_age": "7d"}}},
    });
    let s = phase_summaries(&phases);
    assert_eq!(
        s,
        vec![
            IlmPhaseSummary {
                name: "hot".into(),
                min_age: "0ms".into(),
                actions: vec!["set_priority".into(), "rollover".into()]
            },
            IlmPhaseSummary {
                name: "warm".into(),
                min_age: "7d".into(),
                actions: vec!["set_priority".into(), "forcemerge".into()]
            },
            IlmPhaseSummary {
                name: "delete".into(),
                min_age: "30d".into(),
                actions: vec!["delete".into()]
            },
        ]
    );
    assert!(phase_summaries(&json!(null)).is_empty());
    assert!(phase_summaries(&json!({})).is_empty());
    // An unknown phase and an unknown action are kept, after the known ones.
    let s = phase_summaries(
        &json!({"zzz": {"actions": {"b": {}, "a": {}, "rollover": {}}}, "cold": {}}),
    );
    assert_eq!(s[0].name, "cold");
    assert!(s[0].actions.is_empty());
    assert_eq!(s[1].actions, vec!["rollover", "a", "b"]);
}

// ---- the policy list ----

fn policies_json() -> Vec<u8> {
    // The shape of GET _ilm/policy with the filter_path of POLICIES_PATH.
    serde_json::to_vec(&json!({
        "zeta": {
            "version": 3,
            "modified_date": "2026-11-05T10:20:30.123Z",
            "policy": {"phases": {"hot": {"actions": {"rollover": {}}}}},
            "in_use_by": {"indices": ["a", "b", "c"], "data_streams": ["ds"], "composable_templates": []}
        },
        "Alpha": {
            "version": 1,
            "modified_date": 5000,
            "policy": {"phases": {"delete": {"min_age": "1d", "actions": {"delete": {}}}}},
            "in_use_by": {"indices": [], "data_streams": [], "composable_templates": ["t1", "t2"]}
        },
        "bare": {"policy": {"phases": {}}}
    }))
    .unwrap()
}

#[test]
fn the_policy_list_is_parsed_with_counts_and_summaries() {
    let t = parse_policies(&policies_json(), 42).unwrap();
    assert_eq!(t.len(), 3);
    let w = t.window(&IlmPolicyQuery::default()).unwrap();
    let names: Vec<&str> = w.rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        ["Alpha", "bare", "zeta"],
        "case-insensitive name order"
    );
    let zeta = &w.rows[2];
    assert_eq!(zeta.version, Some(3));
    assert_eq!(zeta.modified_ms, Some(1_793_874_030_123));
    assert_eq!(
        (
            zeta.in_use_indices,
            zeta.in_use_data_streams,
            zeta.in_use_templates
        ),
        (3, 1, 0)
    );
    assert_eq!(zeta.phases.len(), 1);
    let alpha = &w.rows[0];
    assert_eq!((alpha.modified_ms, alpha.in_use_templates), (Some(5000), 2));
    let bare = &w.rows[1];
    assert_eq!(
        (bare.version, bare.modified_ms, bare.phases.len()),
        (None, None, 0)
    );
    assert_eq!((w.total, w.matched, w.version, w.taken_at), (3, 3, 42, 42));
}

#[test]
fn counting_does_not_keep_the_names_and_accepts_any_array() {
    let names: Vec<String> = (0..50_000).map(|i| format!("index-{i}")).collect();
    let body =
        serde_json::to_vec(&json!({"p": {"version": 1, "in_use_by": {"indices": names}}})).unwrap();
    let t = parse_policies(&body, 0).unwrap();
    assert_eq!(t.rows[0].in_use_indices, 50_000);
    assert!(parse_policies(b"[]", 0).is_err());
    assert!(parse_policies(b"not json", 0).is_err());
}

#[test]
fn policies_are_searched_sorted_and_paged() {
    let t = parse_policies(&policies_json(), 1).unwrap();
    let q = |sort: &str, dir: &str, q: &str| IlmPolicyQuery {
        sort: Some(sort.into()),
        dir: Some(dir.into()),
        q: Some(q.into()),
        ..Default::default()
    };
    let names =
        |w: IlmPolicyWindow| -> Vec<String> { w.rows.into_iter().map(|r| r.name).collect() };
    assert_eq!(
        names(t.window(&q("indices", "desc", "")).unwrap()),
        ["zeta", "Alpha", "bare"]
    );
    assert_eq!(
        names(t.window(&q("templates", "desc", "")).unwrap()),
        ["Alpha", "bare", "zeta"]
    );
    // Rows without a version or date come last in both directions.
    assert_eq!(
        names(t.window(&q("version", "asc", "")).unwrap()),
        ["Alpha", "zeta", "bare"]
    );
    assert_eq!(
        names(t.window(&q("version", "desc", "")).unwrap()),
        ["zeta", "Alpha", "bare"]
    );
    assert_eq!(
        names(t.window(&q("modified", "asc", "")).unwrap()),
        ["Alpha", "zeta", "bare"]
    );
    assert_eq!(
        names(t.window(&q("name", "desc", "")).unwrap()),
        ["zeta", "bare", "Alpha"]
    );
    // Search: substring, glob, case-insensitive.
    assert_eq!(
        names(t.window(&q("name", "asc", "ALP")).unwrap()),
        ["Alpha"]
    );
    assert_eq!(names(t.window(&q("name", "asc", "z*")).unwrap()), ["zeta"]);
    assert_eq!(t.window(&q("name", "asc", "zzz")).unwrap().matched, 0);
    // Paging.
    let w = t
        .window(&IlmPolicyQuery {
            offset: Some(1),
            limit: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        (w.matched, w.offset, w.rows.len(), w.rows[0].name.as_str()),
        (3, 1, 1, "bare")
    );
    // Refusals.
    assert!(err(t.window(&q("bogus", "asc", ""))).contains("bogus"));
    assert!(err(t.window(&q("name", "up", ""))).contains("dir"));
    assert!(err(t.window(&q("name", "asc", "a\u{1}b"))).contains("control"));
}

#[test]
fn one_policy_is_parsed_with_capped_in_use_lists() {
    let indices: Vec<String> = (0..500).map(|i| format!("idx-{i:04}")).collect();
    let body = serde_json::to_vec(&json!({
        "p1": {
            "version": 2,
            "modified_date": "2026-11-05T10:20:30Z",
            "policy": {"phases": {"hot": {"actions": {"rollover": {}}}}, "_meta": {"owner": "x"}},
            "in_use_by": {"indices": indices, "data_streams": ["b", "A"], "composable_templates": []}
        }
    }))
    .unwrap();
    let d = parse_policy_detail("p1", &body).unwrap();
    assert_eq!((d.name.as_str(), d.version), ("p1", Some(2)));
    assert_eq!(d.in_use_by.indices.len(), IN_USE_CAP);
    assert_eq!(d.in_use_by.indices_total, 500);
    assert_eq!(d.in_use_by.indices[0], "idx-0000");
    assert_eq!(d.in_use_by.data_streams, ["A", "b"]);
    assert_eq!(
        (d.in_use_by.data_streams_total, d.in_use_by.templates_total),
        (2, 0)
    );
    assert_eq!(d.policy["_meta"]["owner"], "x");
    assert_eq!(d.phases[0].actions, ["rollover"]);
    assert!(parse_policy_detail("p1", b"{}").is_err());
}

// ---- the explain table ----

fn explain_json() -> Vec<u8> {
    // The shape of GET {pattern}/_ilm/explain with the filter_path of EXPLAIN_FILTER.
    serde_json::to_vec(&json!({"indices": {
        "logs-000002": {"managed": true, "policy": "pa", "phase": "hot", "action": "rollover", "step": "check-rollover-ready",
            "age": "3.2d", "lifecycle_date_millis": 2000, "phase_time_millis": 2500,
            "step_info": {"message": "Waiting for conditions"}, "time_since_index_creation": "3.2d"},
        "logs-000001": {"managed": true, "policy": "pa", "phase": "warm", "action": "migrate", "step": "ERROR",
            "age": "9d", "lifecycle_date_millis": 1000, "failed_step": "check-migration",
            "is_auto_retryable_error": true, "failed_step_retry_count": 4,
            "step_info": {"type": "illegal_state_exception", "reason": "x".repeat(400)}},
        "other": {"managed": true, "policy": "pb", "phase": "delete", "action": "delete", "step": "delete", "age": "40d", "lifecycle_date_millis": 500},
        "plain": {"managed": false},
        "legacy": {"managed": true, "policy": "pa"}
    }}))
    .unwrap()
}

fn row<'a>(t: &'a ExplainTable, name: &str) -> &'a IlmIndexRow {
    t.rows.iter().find(|r| r.index == name).expect("row")
}

#[test]
fn the_explain_table_keeps_what_the_filter_path_leaves() {
    let t = parse_explain(&explain_json(), 7).unwrap();
    assert_eq!(t.len(), 5);
    assert!(!t.truncated);
    let failed = row(&t, "logs-000001");
    assert!(failed.failed);
    assert_eq!(failed.failed_step.as_deref(), Some("check-migration"));
    assert_eq!(
        (failed.retryable, failed.retry_count),
        (Some(true), Some(4))
    );
    let reason = failed.reason.as_deref().unwrap();
    assert_eq!(
        reason.chars().count(),
        REASON_CAP + 1,
        "cut with an ellipsis"
    );
    assert!(reason.ends_with('…'));
    let waiting = row(&t, "logs-000002");
    assert!(!waiting.failed);
    assert_eq!(waiting.reason.as_deref(), Some("Waiting for conditions"));
    assert_eq!(
        (waiting.lifecycle_ms, waiting.phase_time_ms),
        (Some(2000), Some(2500))
    );
    let plain = row(&t, "plain");
    assert!(!plain.managed);
    assert_eq!(
        (
            plain.policy.as_deref(),
            plain.phase.as_deref(),
            plain.failed
        ),
        (None, None, false)
    );
    // An entry without `managed` but with a policy counts as managed.
    assert!(row(&t, "legacy").managed);
    // Natural order: by name.
    let names: Vec<&str> = t.rows.iter().map(|r| r.index.as_str()).collect();
    assert_eq!(
        names,
        ["legacy", "logs-000001", "logs-000002", "other", "plain"]
    );
}

#[test]
fn an_error_step_without_a_failed_step_still_counts_as_failed() {
    let body = serde_json::to_vec(
        &json!({"indices": {"i": {"managed": true, "policy": "p", "step": "ERROR"}}}),
    )
    .unwrap();
    let t = parse_explain(&body, 0).unwrap();
    assert!(t.rows[0].failed);
}

#[test]
fn the_row_cap_is_hard_and_flagged() {
    let mut map = serde_json::Map::new();
    for i in 0..(MAX_ROWS + 10) {
        map.insert(format!("i-{i:06}"), json!({"managed": true, "policy": "p"}));
    }
    let body = serde_json::to_vec(&json!({"indices": map})).unwrap();
    let t = parse_explain(&body, 0).unwrap();
    assert_eq!(t.len(), MAX_ROWS);
    assert!(t.truncated);
    let w = t
        .window(&IlmIndexQuery {
            limit: Some(500),
            ..Default::default()
        })
        .unwrap();
    assert_eq!((w.total as usize, w.truncated), (MAX_ROWS, true));
}

fn iq(f: impl FnOnce(&mut IlmIndexQuery)) -> IlmIndexQuery {
    let mut q = IlmIndexQuery::default();
    f(&mut q);
    q
}

fn index_names(w: IlmIndexWindow) -> Vec<String> {
    w.rows.into_iter().map(|r| r.index).collect()
}

#[test]
fn the_text_filter_searches_every_column_of_the_index_table() {
    let t = parse_explain(&explain_json(), 1).unwrap();
    let run = |text: &str| index_names(t.window(&iq(|q| q.q = Some(text.into()))).unwrap());
    // Phase, action, step, policy, age text, and the reason, not only the name.
    assert_eq!(run("warm"), ["logs-000001"]);
    assert_eq!(run("pb delete"), ["other"]);
    assert_eq!(run("ROLLOVER hot"), ["logs-000002"]);
    assert_eq!(run("error"), ["logs-000001"]);
    assert_eq!(run("check-migration"), ["logs-000001"]);
    assert_eq!(run("9d"), ["logs-000001"]);
    assert_eq!(run("waiting for conditions"), ["logs-000002"]);
    assert_eq!(run("logs-0000* pa"), ["logs-000001", "logs-000002"]);
    assert!(run("logs zzz").is_empty());
    // Combined with the phase filter.
    let both = t
        .window(&iq(|q| {
            q.q = Some("pa".into());
            q.phase = Some("hot".into());
        }))
        .unwrap();
    assert_eq!(index_names(both), ["logs-000002"]);
}

#[test]
fn the_text_filter_searches_every_column_of_the_policy_table() {
    let t = parse_policies(&policies_json(), 1).unwrap();
    let run = |text: &str| {
        policy_names_of(
            t.window(&IlmPolicyQuery {
                q: Some(text.into()),
                ..Default::default()
            })
            .unwrap(),
        )
    };
    assert_eq!(run("delete 1d"), ["Alpha"]);
    assert_eq!(run("rollover"), ["zeta"]);
    assert_eq!(run("2026-11-05"), ["zeta"]);
    assert_eq!(run("ZETA 3"), ["zeta"]);
    assert!(run("zeta alpha").is_empty());
    assert!(run("zzz").is_empty());
}

#[test]
fn the_table_filters_by_phase_and_policy_and_sorts() {
    let t = parse_explain(&explain_json(), 1).unwrap();
    assert_eq!(
        index_names(t.window(&iq(|q| q.phase = Some("warm".into()))).unwrap()),
        ["logs-000001"]
    );
    assert_eq!(
        index_names(t.window(&iq(|q| q.policy = Some("pb".into()))).unwrap()),
        ["other"]
    );
    let w = t.window(&iq(|q| q.policy = Some("pa".into()))).unwrap();
    assert_eq!((w.total, w.matched), (5, 3));
    // Age: youngest (latest lifecycle date) first when ascending, rows without a date last.
    let by_age = index_names(t.window(&iq(|q| q.sort = Some("age".into()))).unwrap());
    assert_eq!(
        by_age,
        ["logs-000002", "logs-000001", "other", "legacy", "plain"]
    );
    let by_age_desc = index_names(
        t.window(&iq(|q| {
            q.sort = Some("age".into());
            q.dir = Some("desc".into());
        }))
        .unwrap(),
    );
    assert_eq!(
        by_age_desc,
        ["other", "logs-000001", "logs-000002", "legacy", "plain"]
    );
    // Failed first when ascending.
    let by_failed = index_names(t.window(&iq(|q| q.sort = Some("failed".into()))).unwrap());
    assert_eq!(by_failed[0], "logs-000001");
    // Phase order, not alphabetical: hot, warm, delete.
    let by_phase = index_names(t.window(&iq(|q| q.sort = Some("phase".into()))).unwrap());
    assert_eq!(&by_phase[..3], ["logs-000002", "logs-000001", "other"]);
    // Policy sort puts rows without one last in both directions.
    for dir in ["asc", "desc"] {
        let v = index_names(
            t.window(&iq(|q| {
                q.sort = Some("policy".into());
                q.dir = Some(dir.into());
            }))
            .unwrap(),
        );
        assert_eq!(v.last().map(String::as_str), Some("plain"));
    }
}

#[test]
fn the_table_refuses_bad_filters() {
    let t = parse_explain(&explain_json(), 1).unwrap();
    assert!(err(t.window(&iq(|q| q.sort = Some("nope".into())))).contains("nope"));
    assert!(err(t.window(&iq(|q| q.dir = Some("sideways".into())))).contains("dir"));
    assert!(err(t.window(&iq(|q| q.phase = Some("lukewarm".into())))).contains("phase"));
    assert!(err(t.window(&iq(|q| q.policy = Some("a b".into())))).contains("policy"));
}

#[test]
fn the_fetch_asks_elasticsearch_for_little() {
    // The text filter runs on the table, so it is not part of the fetch.
    let f = ExplainFetch::from_query(&iq(|q| q.q = Some("Logs".into()))).unwrap();
    assert_eq!(f.pattern, "*");
    assert_eq!(
        f.key(),
        ExplainFetch::from_query(&iq(|_| {})).unwrap().key()
    );
    assert!(f.only_managed && !f.only_errors, "managed only by default");
    let path = f.path();
    assert!(path.starts_with("/%2A/_ilm/explain?only_managed=true&only_errors=false"));
    assert!(path.contains("filter_path=indices.*.managed"));
    assert!(path.contains("expand_wildcards=open,hidden"));
    assert!(!path.contains("phase_execution") && !path.contains("stack_trace"));
    let f2 = ExplainFetch::from_query(&iq(|q| {
        q.only_managed = Some(false);
        q.only_errors = Some(true);
    }))
    .unwrap();
    assert_ne!(f.key(), f2.key());
    assert_eq!(f2.pattern, "*");
    // The phase and policy filters are not part of the fetch: tables are shared between them.
    let f3 = ExplainFetch::from_query(&iq(|q| {
        q.q = Some("Logs".into());
        q.phase = Some("hot".into());
        q.policy = Some("p".into());
    }))
    .unwrap();
    assert_eq!(f3.key(), f.key());
}

// ---- one index ----

#[test]
fn the_detail_of_one_index_keeps_the_explain_and_cuts_the_stack_trace() {
    let body = serde_json::to_vec(&json!({"indices": {"i-1": {
        "index": "i-1", "managed": true, "policy": "p", "phase": "hot", "action": "rollover", "step": "ERROR",
        "failed_step": "check-rollover-ready", "age": "1d",
        "step_info": {"type": "illegal_argument_exception", "reason": "no alias", "stack_trace": "s".repeat(20_000)},
        "phase_execution": {"policy": "p", "version": 1, "phase_definition": {"min_age": "0ms", "actions": {}}}
    }}}))
    .unwrap();
    let d = parse_index_detail("i-1", &body).unwrap();
    assert!(d.summary.failed);
    assert_eq!(d.summary.reason.as_deref(), Some("no alias"));
    assert_eq!(d.explain["phase_execution"]["version"], 1);
    let trace = d.explain["step_info"]["stack_trace"].as_str().unwrap();
    assert_eq!(trace.chars().count(), STACK_TRACE_CAP + 1);
    assert!(parse_index_detail("other", &body).is_err());
    // An index without a policy.
    let body =
        serde_json::to_vec(&json!({"indices": {"u": {"index": "u", "managed": false}}})).unwrap();
    let d = parse_index_detail("u", &body).unwrap();
    assert!(!d.summary.managed);
}

// ---- writes ----

#[test]
fn policy_bodies_need_a_policy_with_phases() {
    assert!(validate_policy_body(&json!({"policy": {"phases": {}}})).is_ok());
    assert!(validate_policy_body(&json!({"policy": {"phases": {"hot": {}}, "_meta": {}}})).is_ok());
    assert!(err(validate_policy_body(&json!([]))).contains("object"));
    assert!(err(validate_policy_body(&json!({}))).contains("policy"));
    assert!(err(validate_policy_body(&json!({"policy": []}))).contains("policy"));
    assert!(err(validate_policy_body(&json!({"policy": {}}))).contains("phases"));
    assert!(err(validate_policy_body(&json!({"policy": {"phases": []}}))).contains("phases"));
    assert!(
        err(validate_policy_body(
            &json!({"phases": {}, "policy": {"phases": {}}})
        ))
        .contains("unexpected field")
    );
}

#[test]
fn policy_writes_are_built_with_encoded_names() {
    let c = put_policy_call("my.policy", json!({"policy": {"phases": {}}})).unwrap();
    assert_eq!(
        (c.method, c.path.as_str()),
        (WriteMethod::Put, "/_ilm/policy/my.policy")
    );
    assert!(c.body.is_some());
    assert!(put_policy_call("bad/name", json!({"policy": {"phases": {}}})).is_err());
    assert!(put_policy_call("ok", json!({"policy": {}})).is_err());
    let d = delete_policy_call("p@1").unwrap();
    assert_eq!(
        (d.method, d.path.as_str(), d.body),
        (WriteMethod::Delete, "/_ilm/policy/p%401", None)
    );
    assert!(delete_policy_call("_x").is_err());
}

#[test]
fn index_actions_need_a_concrete_index() {
    assert_eq!(retry_call("logs-1").unwrap().path, "/logs-1/_ilm/retry");
    assert_eq!(
        remove_call(".ds-logs-1").unwrap().path,
        "/.ds-logs-1/_ilm/remove"
    );
    for bad in ["", "logs-*", "a,b", "_all", "a/b"] {
        assert!(
            retry_call(bad).is_err() && remove_call(bad).is_err(),
            "{bad:?}"
        );
    }
    assert!(mode_call(true).path.ends_with("/start"));
    assert!(mode_call(false).path.ends_with("/stop"));
}

fn mv(body: Value) -> Result<IlmMoveRequest, QueryError> {
    parse_move(body)
}

#[test]
fn the_move_request_is_validated() {
    let ok = json!({"current_step": {"phase": "hot", "action": "rollover", "name": "check-rollover-ready"},
        "next_step": {"phase": "warm"}});
    let r = mv(ok).unwrap();
    let call = move_call("idx", &r).unwrap();
    assert_eq!(call.path, "/_ilm/move/idx");
    // Only what was given is forwarded.
    assert_eq!(call.body.unwrap()["next_step"], json!({"phase": "warm"}));
    assert!(
        mv(
            json!({"current_step": {"phase": "hot", "action": "rollover", "name": "ERROR"},
        "next_step": {"phase": "warm", "action": "migrate", "name": "check-migration"}})
        )
        .is_ok()
    );
    // Refusals.
    let cur = json!({"phase": "hot", "action": "rollover", "name": "x"});
    assert!(err(mv(json!({"next_step": {"phase": "warm"}}))).contains("invalid move request"));
    assert!(err(mv(json!({"current_step": {"phase": "hot", "action": "rollover"}, "next_step": {"phase": "warm"}}))).contains("invalid move request"));
    assert!(
        err(mv(
            json!({"current_step": cur, "next_step": {"phase": "lukewarm"}})
        ))
        .contains("next_step.phase")
    );
    assert!(
        err(mv(
            json!({"current_step": cur, "next_step": {"phase": "warm", "name": "x"}})
        ))
        .contains("needs next_step.action")
    );
    assert!(
        err(mv(
            json!({"current_step": cur, "next_step": {"phase": "warm", "action": "a b"}})
        ))
        .contains("next_step.action")
    );
    assert!(err(mv(json!({"current_step": {"phase": "hot", "action": "", "name": "x"}, "next_step": {"phase": "warm"}}))).contains("current_step.action"));
    assert!(
        err(mv(
            json!({"current_step": cur, "next_step": {"phase": "warm"}, "extra": 1})
        ))
        .contains("invalid move request")
    );
    assert!(
        err(mv(
            json!({"current_step": cur, "next_step": {"phase": "warm", "bogus": 1}})
        ))
        .contains("invalid move request")
    );
    assert!(
        move_call(
            "logs-*",
            &mv(json!({"current_step": cur, "next_step": {"phase": "warm"}})).unwrap()
        )
        .is_err()
    );
}

#[test]
fn the_assign_request_becomes_a_settings_update() {
    let r = parse_assign(json!({"policy": "ap-ilm-test"})).unwrap();
    let c = assign_call("idx-1", &r).unwrap();
    assert_eq!(
        (c.method, c.path.as_str()),
        (WriteMethod::Put, "/idx-1/_settings")
    );
    assert_eq!(
        c.body.unwrap(),
        json!({"index.lifecycle.name": "ap-ilm-test"})
    );
    let r = parse_assign(json!({"policy": "p", "rollover_alias": "logs-write"})).unwrap();
    assert_eq!(
        assign_call("idx-1", &r).unwrap().body.unwrap(),
        json!({"index.lifecycle.name": "p", "index.lifecycle.rollover_alias": "logs-write"})
    );
    assert!(err(parse_assign(json!({}))).contains("invalid assign request"));
    assert!(err(parse_assign(json!({"policy": "a b"}))).contains("policy"));
    assert!(
        err(parse_assign(
            json!({"policy": "p", "rollover_alias": "a/b"})
        ))
        .contains("rollover alias")
    );
    assert!(err(parse_assign(json!({"policy": "p", "x": 1}))).contains("invalid assign request"));
    assert!(assign_call("logs-*", &parse_assign(json!({"policy": "p"})).unwrap()).is_err());
}

// ---- sizes and document counts ----

fn cat_json() -> Vec<u8> {
    // The shape of GET _cat/indices/{pattern}?format=json&bytes=b with the three columns.
    serde_json::to_vec(&json!([
        {"index": "logs-000001", "docs.count": "1500", "store.size": "2000", "pri.store.size": "1000"},
        {"index": "logs-000002", "docs.count": "90", "store.size": "9000000000", "pri.store.size": "4500000000"},
        {"index": "other", "docs.count": null, "store.size": null, "pri.store.size": null},
        {"index": "unrelated", "docs.count": "1", "store.size": "1", "pri.store.size": "1"}
    ]))
    .unwrap()
}

#[test]
fn sizes_come_from_the_cat_answer() {
    let t = parse_explain_sized(&explain_json(), Some(&cat_json()), 1).unwrap();
    let big = row(&t, "logs-000002");
    assert_eq!(
        (big.docs, big.pri_size_bytes, big.size_bytes),
        (Some(90), Some(4_500_000_000), Some(9_000_000_000))
    );
    // A closed index has nulls, an index the cat does not list has nothing.
    let closed = row(&t, "other");
    assert_eq!((closed.docs, closed.size_bytes), (None, None));
    assert_eq!(row(&t, "plain").size_bytes, None);
    // Without the cat answer (refused) the table still parses.
    let t = parse_explain_sized(&explain_json(), None, 1).unwrap();
    assert_eq!(row(&t, "logs-000002").size_bytes, None);
}

#[test]
fn the_table_sorts_by_documents_and_sizes_as_numbers() {
    let t = parse_explain_sized(&explain_json(), Some(&cat_json()), 1).unwrap();
    for (column, asc) in [
        ("docs", ["logs-000002", "logs-000001"]),
        ("pri_size", ["logs-000001", "logs-000002"]),
        ("size", ["logs-000001", "logs-000002"]),
    ] {
        let up = index_names(
            t.window(&iq(|q| {
                q.sort = Some(column.into());
                q.limit = Some(2);
            }))
            .unwrap(),
        );
        assert_eq!(up, asc, "{column} ascending");
        let down = index_names(
            t.window(&iq(|q| {
                q.sort = Some(column.into());
                q.dir = Some("desc".into());
                q.limit = Some(2);
            }))
            .unwrap(),
        );
        assert_eq!(down, [asc[1], asc[0]], "{column} descending");
    }
    // Rows without a value come last in both directions.
    let w = t
        .window(&iq(|q| {
            q.sort = Some("size".into());
            q.dir = Some("desc".into());
        }))
        .unwrap();
    assert_eq!(w.rows[0].index, "logs-000002");
    assert!(w.rows[2..].iter().all(|r| r.size_bytes.is_none()));
}

#[test]
fn the_sizes_are_asked_with_three_columns_for_the_same_pattern() {
    let fetch = ExplainFetch {
        pattern: "logs-*".into(),
        only_managed: true,
        only_errors: false,
    };
    let path = fetch.cat_path();
    assert!(path.starts_with("/_cat/indices/logs-"), "{path}");
    assert!(path.contains("bytes=b"));
    assert!(path.contains("h=index,docs.count,store.size,pri.store.size"));
    assert!(!path.contains("_cluster/state"));
}

// ---- retention ----

#[test]
fn ages_are_read_in_every_unit() {
    for (text, ms) in [
        ("7d", 604_800_000),
        ("36h", 129_600_000),
        ("90m", 5_400_000),
        ("30s", 30_000),
        ("0ms", 0),
        ("250ms", 250),
        ("1500micros", 2),
        ("2000000nanos", 2),
        ("1.5d", 129_600_000),
        (" 12h ", 43_200_000),
        ("-1d", -86_400_000),
    ] {
        assert_eq!(age_to_ms(text), Some(ms), "{text}");
    }
    for bad in ["", "d", "7", "7w", "seven days", "7 days", "1e400d"] {
        assert_eq!(age_to_ms(bad), None, "{bad:?}");
    }
}

fn spans(r: &IlmRetention) -> Vec<(&str, Option<i64>)> {
    r.tiers
        .iter()
        .map(|t| (t.name.as_str(), t.duration_ms))
        .collect()
}

const DAY: i64 = 86_400_000;

#[test]
fn a_tier_lasts_until_the_next_phase_and_delete_is_the_total_age() {
    let r = retention(&json!({
        "hot": {"min_age": "0ms"},
        "warm": {"min_age": "7d"},
        "cold": {"min_age": "30d"},
        "frozen": {"min_age": "60d"},
        "delete": {"min_age": "365d"}
    }));
    assert_eq!(
        spans(&r),
        [
            ("hot", Some(7 * DAY)),
            ("warm", Some(23 * DAY)),
            ("cold", Some(30 * DAY)),
            ("frozen", Some(305 * DAY))
        ]
    );
    assert_eq!(r.delete_after_ms, Some(365 * DAY));
}

#[test]
fn missing_phases_are_skipped_and_the_last_tier_without_delete_has_no_end() {
    // hot runs to the next phase that exists, here cold.
    let r =
        retention(&json!({"hot": {}, "cold": {"min_age": "14d"}, "delete": {"min_age": "90d"}}));
    assert_eq!(
        spans(&r),
        [("hot", Some(14 * DAY)), ("cold", Some(76 * DAY))]
    );
    // Without a delete phase the last tier lasts for good.
    let r = retention(&json!({"hot": {"min_age": "0ms"}, "warm": {"min_age": "7d"}}));
    assert_eq!(spans(&r), [("hot", Some(7 * DAY)), ("warm", None)]);
    assert_eq!(r.delete_after_ms, None);
    // Only a delete phase: no tier at all.
    let r = retention(&json!({"delete": {"min_age": "30d"}}));
    assert!(r.tiers.is_empty());
    assert_eq!(r.delete_after_ms, Some(30 * DAY));
    // A phase without min_age starts at 0.
    let r = retention(&json!({"hot": {}, "delete": {}}));
    assert_eq!(spans(&r), [("hot", Some(0))]);
    assert_eq!(r.delete_after_ms, Some(0));
    // Nothing.
    assert_eq!(retention(&json!({})), IlmRetention::default());
    assert_eq!(retention(&json!(null)), IlmRetention::default());
}

#[test]
fn units_mix_and_a_later_phase_that_starts_earlier_gives_zero() {
    let r = retention(&json!({
        "hot": {"min_age": "0ms"},
        "warm": {"min_age": "36h"},
        "cold": {"min_age": "1d"},
        "delete": {"min_age": "720h"}
    }));
    assert_eq!(
        spans(&r),
        [
            ("hot", Some(DAY * 3 / 2)),
            ("warm", Some(0)),
            ("cold", Some(29 * DAY))
        ]
    );
    assert_eq!(r.delete_after_ms, Some(30 * DAY));
    // A phase with an unreadable min_age counts as absent.
    let r =
        retention(&json!({"hot": {}, "warm": {"min_age": "soon"}, "delete": {"min_age": "2d"}}));
    assert_eq!(spans(&r), [("hot", Some(2 * DAY))]);
}

fn policy_list_json() -> Vec<u8> {
    let p = |phases: Value| json!({"version": 1, "policy": {"phases": phases}, "in_use_by": {}});
    serde_json::to_vec(&json!({
        "short": p(json!({"hot": {}, "delete": {"min_age": "7d"}})),
        "long": p(json!({"hot": {}, "warm": {"min_age": "10d"}, "delete": {"min_age": "400d"}})),
        "forever": p(json!({"hot": {}, "warm": {"min_age": "3d"}})),
        "empty": p(json!({}))
    }))
    .unwrap()
}

fn pq(sort: &str, dir: &str) -> IlmPolicyQuery {
    IlmPolicyQuery {
        sort: Some(sort.into()),
        dir: Some(dir.into()),
        ..Default::default()
    }
}

fn policy_names_of(w: IlmPolicyWindow) -> Vec<String> {
    w.rows.into_iter().map(|r| r.name).collect()
}

#[test]
fn policies_sort_by_total_retention_and_by_tier() {
    let t = parse_policies(&policy_list_json(), 1).unwrap();
    // Total until delete: a policy that never deletes is the longest, no phases come last.
    assert_eq!(
        policy_names_of(t.window(&pq("retention", "asc")).unwrap()),
        ["short", "long", "forever", "empty"]
    );
    assert_eq!(
        policy_names_of(t.window(&pq("retention", "desc")).unwrap()),
        ["forever", "long", "short", "empty"]
    );
    // A tier: the duration there; policies without the tier come last either way.
    assert_eq!(
        policy_names_of(t.window(&pq("warm", "asc")).unwrap()),
        ["long", "forever", "empty", "short"]
    );
    assert_eq!(
        policy_names_of(t.window(&pq("warm", "desc")).unwrap()),
        ["forever", "long", "empty", "short"]
    );
    assert_eq!(
        policy_names_of(t.window(&pq("hot", "asc")).unwrap())[..3],
        ["forever", "short", "long"].map(String::from)
    );
    assert_eq!(
        policy_names_of(t.window(&pq("delete", "desc")).unwrap())[..2],
        ["long", "short"].map(String::from)
    );
}

// ---- usage: the size of the indices that use a policy ----

fn usage_table() -> PolicyTable {
    let body = serde_json::to_vec(&json!({
        "big": {"version": 1, "in_use_by": {"indices": ["logs-b", "Logs-A", "ghost"]}},
        "small": {"version": 1, "in_use_by": {"indices": ["closed-1", "logs-c"], "data_streams": ["ds"]}},
        "idle": {"version": 1, "in_use_by": {}}
    }))
    .unwrap();
    parse_policies(&body, 7).unwrap()
}

#[test]
fn the_size_of_a_policy_joins_its_indices_with_the_snapshot() {
    let t = usage_table();
    let snap = crate::snapshot::testdata::snapshot();
    // Rows are in name order: big, idle, small. logs-b 2000 + Logs-A 4000 (ghost is unknown);
    // closed-1 has no size, logs-c 2000.
    assert_eq!(t.rows()[0].name, "big");
    assert_eq!(t.data_bytes(&snap), [6000, 0, 2000]);
    // Worked out once: a second call is the same table.
    assert_eq!(t.data_bytes(&snap).as_ptr(), t.data_bytes(&snap).as_ptr());
    let w = t
        .window_with(&pq("data", "desc"), Some(t.data_bytes(&snap)))
        .unwrap();
    assert_eq!(
        w.rows
            .iter()
            .map(|r| (r.name.as_str(), r.data_bytes))
            .collect::<Vec<_>>(),
        [
            ("big", Some(6000)),
            ("small", Some(2000)),
            ("idle", Some(0))
        ]
    );
    let w = t
        .window_with(&pq("data", "asc"), Some(t.data_bytes(&snap)))
        .unwrap();
    assert_eq!(policy_names_of(w), ["idle", "small", "big"]);
    // Without sizes the rows carry none.
    assert!(
        t.window(&IlmPolicyQuery::default())
            .unwrap()
            .rows
            .iter()
            .all(|r| r.data_bytes.is_none())
    );
}

#[test]
fn the_sizes_are_asked_for_by_usage_or_the_data_sort() {
    assert!(!wants_usage(&IlmPolicyQuery::default()));
    assert!(!wants_usage(&pq("indices", "asc")));
    assert!(wants_usage(&pq("data", "asc")));
    assert!(wants_usage(&IlmPolicyQuery {
        usage: Some(true),
        ..Default::default()
    }));
    assert!(!wants_usage(&IlmPolicyQuery {
        usage: Some(false),
        ..Default::default()
    }));
}

#[tokio::test]
async fn a_missing_or_unlisted_snapshot_leaves_the_sizes_out_with_a_note() {
    let table = Arc::new(usage_table());
    let q = IlmPolicyQuery {
        usage: Some(true),
        ..Default::default()
    };
    let w = policy_window_usage(Arc::clone(&table), q.clone(), None)
        .await
        .unwrap();
    assert!(
        w.usage_note
            .as_deref()
            .unwrap()
            .contains("could not be loaded")
    );
    assert!(w.rows.iter().all(|r| r.data_bytes.is_none()));
    let snap = Arc::new(crate::snapshot::testdata::snapshot());
    let w = policy_window_usage(Arc::clone(&table), q.clone(), Some(snap))
        .await
        .unwrap();
    assert!(w.usage_note.is_none());
    assert_eq!(
        w.rows.iter().map(|r| r.data_bytes).collect::<Vec<_>>(),
        [Some(6000), Some(0), Some(2000)]
    );
    // An account that may not list the indices: unknown, not zero.
    let mut refused = crate::snapshot::testdata::snapshot();
    refused.limits.unavailable.push(ap_api::Unavailable {
        source: "indices".into(),
        path: "/_cat/indices".into(),
        status: 403,
        message: "no".into(),
    });
    let w = policy_window_usage(table, q, Some(Arc::new(refused)))
        .await
        .unwrap();
    assert!(
        w.usage_note
            .as_deref()
            .unwrap()
            .contains("may not list the indices")
    );
    assert!(w.rows.iter().all(|r| r.data_bytes.is_none()));
}

#[test]
fn only_unmanaged_asks_for_every_index_and_keeps_the_unmanaged_rows() {
    let f = ExplainFetch::from_query(&iq(|q| q.only_unmanaged = Some(true))).unwrap();
    assert!(!f.only_managed, "the unmanaged rows have to be fetched");
    // The same cached table serves the "include unmanaged" view.
    let include = ExplainFetch::from_query(&iq(|q| q.only_managed = Some(false))).unwrap();
    assert_eq!(f.key(), include.key());
    let t = parse_explain(&explain_json(), 7).unwrap();
    let w = t.window(&iq(|q| q.only_unmanaged = Some(true))).unwrap();
    let names: Vec<&str> = w.rows.iter().map(|r| r.index.as_str()).collect();
    assert_eq!(names, ["plain"]);
    assert_eq!(w.matched, 1);
    let both = t.window(&iq(|_| {})).unwrap();
    assert_eq!(both.matched, 5);
}

#[test]
fn only_unmanaged_conflicts_are_refused() {
    assert!(
        validate_index_query(&iq(|q| {
            q.only_unmanaged = Some(true);
            q.only_managed = Some(true);
        }))
        .is_err()
    );
    assert!(
        validate_index_query(&iq(|q| {
            q.only_unmanaged = Some(true);
            q.only_errors = Some(true);
        }))
        .is_err()
    );
    assert!(validate_index_query(&iq(|q| q.only_unmanaged = Some(false))).is_ok());
}
