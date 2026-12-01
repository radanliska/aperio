//! The `[search_analysis]` section: defaults and validation of the slow-log source.

use ap_config::Config;

fn parse(section: &str) -> Result<Config, String> {
    Config::from_toml(&format!("[search_analysis]\n{section}\n")).map_err(|e| e.to_string())
}

#[test]
fn the_source_is_off_by_default_and_the_field_names_are_the_filebeat_ones() {
    let cfg = Config::from_toml("").unwrap();
    let s = &cfg.search_analysis;
    assert_eq!(s.slowlog_pattern(), None);
    assert_eq!(s.slowlog_time_field, "@timestamp");
    assert_eq!(s.slowlog_source_field, "elasticsearch.slowlog.source");
    assert_eq!(s.slowlog_took_field, "elasticsearch.slowlog.took");
    assert_eq!(s.slowlog_took_unit, "ms");
    assert_eq!(s.slowlog_index_field, "elasticsearch.index.name");
    assert_eq!(s.slowlog_node_field, "elasticsearch.node.name");
}

#[test]
fn an_empty_pattern_means_off() {
    let cfg = parse("slowlog_index = \"  \"").unwrap();
    assert_eq!(cfg.search_analysis.slowlog_pattern(), None);
}

#[test]
fn patterns_and_fields_can_be_set() {
    let cfg = parse(
        "slowlog_index = \"filebeat-*, other-logs\"\nslowlog_took_unit = \"ns\"\nslowlog_took_field = \"event.duration\"",
    )
    .unwrap();
    assert_eq!(
        cfg.search_analysis.slowlog_pattern(),
        Some("filebeat-*, other-logs")
    );
    assert_eq!(cfg.search_analysis.slowlog_took_unit, "ns");
}

#[test]
fn bad_values_stop_the_start_and_name_the_key() {
    for (section, key) in [
        ("slowlog_index = \"_all\"", "slowlog_index"),
        ("slowlog_index = \"a/b\"", "slowlog_index"),
        ("slowlog_index = \"a,,b\"", "slowlog_index"),
        ("slowlog_time_field = \"\"", "slowlog_time_field"),
        ("slowlog_source_field = \"a..b\"", "slowlog_source_field"),
        ("slowlog_took_field = \"a b\"", "slowlog_took_field"),
        ("slowlog_index_field = \".x\"", "slowlog_index_field"),
        ("slowlog_node_field = \"x.\"", "slowlog_node_field"),
        ("slowlog_took_unit = \"minutes\"", "slowlog_took_unit"),
    ] {
        let message = parse(section).unwrap_err();
        assert!(message.contains(key), "{section}: {message}");
    }
    assert!(parse("unknown_key = 1").is_err());
}
