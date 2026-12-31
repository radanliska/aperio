//! `docs/CONFIGURATION.md` and the config structs must agree: every key in a table of the
//! document exists, and every key of the structs is documented.
//!
//! The struct side needs no hand-kept list: all config structs use `deny_unknown_fields`, and
//! serde's "unknown field" error names the fields the struct does expect.

use std::collections::BTreeSet;

use ap_config::Config;

const DOC: &str = include_str!("../../../docs/CONFIGURATION.md");

/// Sections as written in the document's key column: the prefix of `section.key`, and the TOML
/// header that opens the section.
const SECTIONS: &[(&str, &str)] = &[
    ("server", "[server]"),
    ("safeguards", "[safeguards]"),
    ("features", "[features]"),
    ("session", "[session]"),
    ("cache", "[cache]"),
    ("console", "[console]"),
    ("debug", "[debug]"),
    ("ui", "[ui]"),
    ("health_check", "[health_check]"),
    ("force_merge", "[force_merge]"),
    ("search_analysis", "[search_analysis]"),
    ("auth", "[auth]"),
    ("auth.ldap", "[auth.ldap]"),
    ("auth.oidc", "[auth.oidc]"),
    ("auth.proxy", "[auth.proxy]"),
    ("auth.local.users[]", "[[auth.local.users]]"),
    ("clusters[]", "[[clusters]]"),
    ("ca_bundles[]", "[[ca_bundles]]"),
];

/// The fields a section accepts, learned from the "expected one of" part of serde's error.
fn struct_fields(header: &str) -> BTreeSet<String> {
    let text = format!("{header}\nzz_unknown_key = 1\n");
    let error = Config::from_toml(&text).expect_err("an unknown key must be refused");
    let message = error.to_string();
    let after = message
        .split_once("unknown field `zz_unknown_key`")
        .unwrap_or_else(|| panic!("unexpected error for {header}: {message}"))
        .1;
    // "...`zz_unknown_key`, expected one of `a`, `b`" (or "expected `a`" / "`a` or `b`"), then
    // possibly the next lines of the report.
    after
        .lines()
        .next()
        .unwrap_or("")
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// `section.key` cells: the first cell of every table row of the document that is a code span
/// with a dot, such as `| \`server.listen\` | ...`.
fn documented_keys() -> BTreeSet<String> {
    DOC.lines()
        .filter_map(|line| {
            let cell = line.strip_prefix("| `")?;
            let key = cell.split_once('`')?.0;
            let ok = key.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '[' | ']')
            });
            (ok && key.contains('.')).then(|| key.to_owned())
        })
        .collect()
}

#[test]
fn every_documented_key_exists_and_every_key_is_documented() {
    let documented = documented_keys();
    assert!(
        documented.len() > 20,
        "the key tables were not found: {documented:?}"
    );

    let mut expected = BTreeSet::new();
    for (prefix, header) in SECTIONS {
        let fields = struct_fields(header);
        assert!(!fields.is_empty(), "no fields learned for {header}");
        for field in fields {
            // `auth` has nested tables: `ldap`, `oidc`, `proxy`, and `local` are documented as
            // `auth.ldap.*`, `auth.oidc.*`, `auth.proxy.*`, and `auth.local.users[].*`, not as keys.
            if *prefix == "auth" && matches!(field.as_str(), "ldap" | "oidc" | "proxy" | "local") {
                continue;
            }
            expected.insert(format!("{prefix}.{field}"));
        }
    }

    let missing: Vec<_> = expected.difference(&documented).collect();
    let unknown: Vec<_> = documented.difference(&expected).collect();
    assert!(
        missing.is_empty(),
        "keys in the config structs but not in docs/CONFIGURATION.md: {missing:?}"
    );
    assert!(
        unknown.is_empty(),
        "keys in docs/CONFIGURATION.md that the config structs do not have: {unknown:?}"
    );
}

#[test]
fn the_top_level_sections_are_all_covered() {
    let text = "zz_unknown_key = 1\n";
    let message = Config::from_toml(text).unwrap_err().to_string();
    let fields: BTreeSet<_> = message
        .split_once("unknown field `zz_unknown_key`")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect();
    let covered: BTreeSet<_> = SECTIONS
        .iter()
        .map(|(prefix, _)| {
            prefix
                .split('.')
                .next()
                .unwrap()
                .trim_end_matches("[]")
                .to_owned()
        })
        .collect();
    assert_eq!(
        fields, covered,
        "a new top-level section needs a row in SECTIONS and a table in the docs"
    );
}

#[test]
fn every_health_check_id_is_documented() {
    let start = DOC.find("### 4.12 `[health_check]`").expect("section 4.12");
    let end = DOC[start..]
        .find("### 4.13")
        .map_or(DOC.len(), |n| start + n);
    let section = &DOC[start..end];
    for id in ap_config::HEALTH_CHECK_IDS {
        assert!(
            section.contains(&format!("`{id}`")),
            "check id {id} is not listed in section 4.12 of docs/CONFIGURATION.md"
        );
    }
}
