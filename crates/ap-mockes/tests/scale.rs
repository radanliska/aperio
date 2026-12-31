//! Scale options of the generator: the shard factor and unique names at 100,000 indices.

use std::collections::HashSet;

use ap_mockes::generator::{GenOptions, generate};

fn opts(indices: usize, shard_factor: u16) -> GenOptions {
    GenOptions {
        indices,
        nodes: 20,
        seed: 7,
        es_version: "8.15.0".to_owned(),
        shard_factor,
    }
}

#[test]
fn shard_factor_two_doubles_the_shards() {
    let one = generate(&opts(2_000, 1)).shards.len() as f64;
    let two = generate(&opts(2_000, 2)).shards.len() as f64;
    let ratio = two / one;
    assert!((1.9..=2.1).contains(&ratio), "ratio {ratio}");
}

#[test]
fn shard_factor_one_is_the_default_output() {
    let a = generate(&opts(500, 1));
    let b = generate(&GenOptions {
        indices: 500,
        nodes: 20,
        seed: 7,
        ..GenOptions::default()
    });
    assert_eq!(a.shards.len(), b.shards.len());
    assert_eq!(
        a.indices.iter().map(|i| i.name.clone()).collect::<Vec<_>>(),
        b.indices.iter().map(|i| i.name.clone()).collect::<Vec<_>>()
    );
}

#[test]
#[ignore = "slow: generates 100,000 indices (run with --release -- --ignored)"]
fn hundred_thousand_indices_have_unique_names() {
    let c = generate(&opts(100_000, 1));
    assert_eq!(c.indices.len(), 100_000);
    let names: HashSet<&str> = c.indices.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names.len(), c.indices.len());
}
