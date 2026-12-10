//! Keeps the conformance crate and the width guest on raiko2's production dependency pins: every
//! registry or git package in their lockfiles must appear, with the same version, source and
//! checksum, in the lockfile of the production code they stand in for.

use std::{collections::BTreeMap, path::PathBuf};

/// `(name, version, source)` -> checksum of one lockfile's packages that have a source.
type Pins = BTreeMap<(String, String, String), Option<String>>;

/// The raiko2 repository root.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The pinned packages of the lockfile at `relative` (path packages carry no source and are skipped).
fn pins(relative: &str) -> Pins {
    let path = repo_root().join(relative);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{relative}: {err}"));
    let mut pins = Pins::new();
    for block in text.split("[[package]]").skip(1) {
        let field = |key: &str| {
            block.lines().find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|rest| rest.strip_prefix(" = \""))
                    .and_then(|rest| rest.strip_suffix('"'))
                    .map(str::to_owned)
            })
        };
        let (Some(name), Some(version)) = (field("name"), field("version")) else {
            panic!("{relative}: package without name or version: {block}");
        };
        if let Some(source) = field("source") {
            let previous = pins.insert((name, version, source), field("checksum"));
            assert!(previous.is_none(), "{relative}: duplicate package");
        }
    }
    assert!(!pins.is_empty(), "{relative}: no pinned packages");
    pins
}

/// Fails unless every pin of `subset` is identical in `production`.
fn assert_subset(subset: &str, production: &str) {
    let production_pins = pins(production);
    let drift: Vec<_> = pins(subset)
        .into_iter()
        .filter(|(key, pin)| production_pins.get(key) != Some(pin))
        .collect();
    assert!(
        drift.is_empty(),
        "{subset} pins packages {production} does not: {drift:?}"
    );
}

#[test]
fn conformance_lock_is_a_subset_of_the_workspace_lock() {
    assert_subset("crates/zk-gas-conformance/Cargo.lock", "Cargo.lock");
}

#[test]
fn width_guest_lock_is_a_subset_of_the_risc0_guest_lock() {
    assert_subset(
        "guests/risc0-zk-gas-width/Cargo.lock",
        "guests/risc0/Cargo.lock",
    );
}
