//! The `[health_check]` section: defaults, the `disabled` list, and the new thresholds.

use ap_config::{Config, HEALTH_CHECK_IDS};

fn parse(section: &str) -> Result<Config, String> {
    Config::from_toml(&format!("[health_check]\n{section}\n")).map_err(|e| e.to_string())
}

#[test]
fn defaults_disable_nothing() {
    let cfg = Config::from_toml("").unwrap();
    assert!(cfg.health_check.disabled.is_empty());
    assert_eq!(cfg.health_check.ilm_unmanaged_warning, 100);
    assert_eq!(cfg.health_check.total_fields_max_indices, 50);
    assert_eq!(cfg.health_check.total_fields_warning_percent, 80);
    assert_eq!(cfg.health_check.total_fields_critical_percent, 95);
    assert_eq!(cfg.health_check.dated_ds_warning, 5);
    assert_eq!(cfg.health_check.dated_ds_critical, 20);
}

#[test]
fn the_dated_stream_thresholds_are_validated() {
    assert!(parse("dated_ds_warning = 1").is_err());
    assert!(parse("dated_ds_critical = 1\ndated_ds_warning = 2").is_err());
    assert!(parse("dated_ds_warning = 0").is_err());
    assert!(parse("dated_ds_warning = 10\ndated_ds_critical = 9").is_err());
    assert!(parse("dated_ds_warning = 10\ndated_ds_critical = 10").is_ok());
    assert!(parse("dated_ds_warning = 2\ndated_ds_critical = 3").is_ok());
    assert!(parse("dated_ds_warning = 30").is_err());
    assert!(parse("disabled = [\"datastream_dated_names\"]").is_ok());
}

#[test]
fn the_dated_stream_ignore_list_is_read_and_validated() {
    assert!(
        Config::from_toml("")
            .unwrap()
            .health_check
            .dated_ds_ignore
            .is_empty()
    );
    let cfg = parse("dated_ds_ignore = [\"logs-legacy-\", \"old.\"]").unwrap();
    assert_eq!(cfg.health_check.dated_ds_ignore, ["logs-legacy-", "old."]);
    assert!(parse("dated_ds_ignore = [\"\"]").is_err());
    assert!(parse("dated_ds_ignore = [\"  \"]").is_err());
}

#[test]
fn known_ids_can_be_disabled() {
    let cfg = parse("disabled = [\"tiny_shards\", \"license\"]").unwrap();
    assert_eq!(cfg.health_check.disabled, ["tiny_shards", "license"]);
    // Every id of the list is accepted.
    let all = HEALTH_CHECK_IDS
        .iter()
        .map(|id| format!("\"{id}\""))
        .collect::<Vec<_>>()
        .join(", ");
    assert!(parse(&format!("disabled = [{all}]")).is_ok());
}

#[test]
fn an_unknown_id_stops_the_start_and_lists_the_valid_ones() {
    let message = parse("disabled = [\"tiny_shards\", \"nope\"]").unwrap_err();
    assert!(message.contains("nope"), "{message}");
    for id in HEALTH_CHECK_IDS {
        assert!(message.contains(id), "{id} missing in: {message}");
    }
}

#[test]
fn the_ids_are_unique() {
    let mut ids = HEALTH_CHECK_IDS.to_vec();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), HEALTH_CHECK_IDS.len());
}

#[test]
fn the_new_thresholds_are_validated() {
    assert!(parse("total_fields_warning_percent = 96").is_err());
    assert!(parse("total_fields_critical_percent = 101").is_err());
    assert!(parse("total_fields_warning_percent = 0").is_err());
    assert!(parse("total_fields_max_indices = 0").is_err());
    assert!(parse("total_fields_max_indices = 1001").is_err());
    assert!(parse("ilm_unmanaged_warning = 0").is_err());
    assert!(parse("total_fields_warning_percent = 70\ntotal_fields_critical_percent = 90\ntotal_fields_max_indices = 200\nilm_unmanaged_warning = 5").is_ok());
}
