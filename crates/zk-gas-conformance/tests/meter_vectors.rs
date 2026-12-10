//! Runs every pinned Lean meter vector through the locked production meter.

use std::{fs, path::PathBuf};

use raiko2_zk_gas_conformance::meter::{METER_FILE, check_meter_json};

/// The corpus directory from `ZK_GAS_VECTORS_DIR`, or `None` to skip. `ZK_GAS_VECTORS_REQUIRED=1`
/// turns a missing directory into a failure.
fn corpus_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("ZK_GAS_VECTORS_DIR").map(PathBuf::from);
    let required = std::env::var_os("ZK_GAS_VECTORS_REQUIRED").is_some_and(|value| value == "1");
    assert!(
        dir.is_some() || !required,
        "ZK_GAS_VECTORS_REQUIRED=1 needs ZK_GAS_VECTORS_DIR"
    );
    dir
}

#[test]
fn meter_vectors_match_lean() {
    let Some(dir) = corpus_dir() else {
        eprintln!("skip: ZK_GAS_VECTORS_DIR unset");
        return;
    };
    let path = dir.join(METER_FILE);
    let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    let count = check_meter_json(&text).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    eprintln!("checked {count} Lean meter vectors");
}
