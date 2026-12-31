//! Checks the Etna encodings that raiko2 implements itself against the values that the contracts
//! and the node test: `testdata/etna_vectors/vectors.json` in taiko-mono.
//!
//! The file comes from the taiko-mono checkout that holds `etna-core`: Cargo fetches the whole commit
//! that `Cargo.toml` pins.

use alloy_primitives::{B256, U256, hex};
use etna_core::{fallback::FallbackKeys, types::GenerationRecord};
use raiko2_protocol_etna::{
    anchor::{
        ANCHOR_INBOX_SLOTS, COMMITTEE_INBOX_SLOTS, CONTEXT_INBOX_SLOTS, REFERENCE_INBOX_SLOTS,
    },
    consensus::{authenticate_origin, origin_slots},
    statement::{LandInput, LandStatement, cut_hash, cut_leaf},
};
use serde_json::Value;
use std::{fmt::Debug, fs, path::Path, process::Command, str::FromStr, sync::LazyLock};

static VECTORS: LazyLock<Value> = LazyLock::new(|| {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let manifests: Vec<_> = list(&metadata["packages"])
        .iter()
        .filter(|package| package["name"] == "etna-core")
        .map(|package| text(&package["manifest_path"]))
        .collect();
    let [manifest] = manifests[..] else {
        panic!("expected one etna-core in the workspace: {manifests:?}");
    };
    // <taiko-mono>/packages/taiko-client-rs/crates/etna-core/Cargo.toml
    let path = Path::new(manifest)
        .ancestors()
        .nth(5)
        .unwrap()
        .join("testdata/etna_vectors/vectors.json");
    let vectors: Value = serde_json::from_slice(
        &fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())),
    )
    .unwrap();
    assert_eq!(vectors["schema_version"], "13");
    vectors
});

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

/// A nonempty array, so that no loop over vectors passes without a case.
fn list(value: &Value) -> &[Value] {
    let items = value.as_array().unwrap();
    assert_ne!(items.len(), 0);
    items
}

/// A decimal integer, or a hex hash or address.
fn parse<T: FromStr<Err: Debug>>(value: &Value) -> T {
    text(value).parse().unwrap()
}

fn hashes(value: &Value) -> Vec<B256> {
    value.as_array().unwrap().iter().map(parse).collect()
}

#[test]
fn cuts_match() {
    for row in list(&VECTORS["cuts"]["table"]) {
        assert_eq!(
            cut_leaf(
                parse(&row["height"]),
                parse(&row["block_hash"]),
                parse(&row["comet_hash"]),
            ),
            parse::<B256>(&row["leaf"]),
            "height {}",
            row["height"]
        );
    }
    for cut in list(&VECTORS["cuts"]["cut_hashes"]) {
        assert_eq!(
            cut_hash(&hashes(&cut["leaves"])),
            parse::<B256>(&cut["cut_hash"]),
            "{}",
            cut["name"]
        );
    }
}

#[test]
fn landing_statements_match() {
    for vector in list(&VECTORS["land_statements"]) {
        let inputs = &vector["inputs"];
        let parent_height: U256 = parse(&inputs["parent_height"]);
        let last_height: U256 = parse(&inputs["last_height"]);
        let cut_leaves: Vec<B256> = list(&VECTORS["cuts"]["table"])
            .iter()
            .filter(|row| {
                let height: U256 = parse(&row["height"]);
                parent_height < height && height < last_height
            })
            .map(|row| parse(&row["leaf"]))
            .collect();
        let statement = LandStatement {
            l1_chain_id: parse(&inputs["l1_chain_id"]),
            l2_chain_id: parse(&VECTORS["config"]["inputs"]["l2_chain_id"]),
            inbox: parse(&inputs["inbox"]),
            generation: parse(&inputs["generation"]),
            parent_hash: parse(&inputs["parent_hash"]),
            parent_comet_hash: parse(&inputs["parent_comet_hash"]),
            config_hash: parse(&inputs["config_hash"]),
            input: LandInput {
                parent_height,
                last_height,
                last_block_hash: parse(&inputs["last_block_hash"]),
                last_comet_hash: parse(&inputs["last_comet_hash"]),
                last_state_root: parse(&inputs["last_state_root"]),
                l1_reference_block_number: parse(&inputs["l1_reference_block_number"]),
            },
            l1_reference_block_hash: parse(&inputs["l1_reference_block_hash"]),
            blob_hashes: &hashes(&inputs["blob_hashes"]),
            cut_leaves: &cut_leaves,
        };
        let name = &vector["name"];
        assert_eq!(
            hex::encode_prefixed(statement.preimage()),
            text(&vector["preimage"]),
            "{name}"
        );
        assert_eq!(statement.try_digest(), Ok(parse(&vector["hash"])), "{name}");
    }
}

#[test]
fn inbox_slots_match() {
    let inbox = &VECTORS["layout"]["inbox"];
    let slot = |name: &str| parse::<u64>(&inbox["slots"][name]);
    assert_eq!(
        REFERENCE_INBOX_SLOTS,
        ["recovery_generation", "config_hash"].map(slot)
    );
    assert_eq!(
        COMMITTEE_INBOX_SLOTS,
        ["fallback_keys_hash", "min_total_stake"].map(slot)
    );
    assert_eq!(
        CONTEXT_INBOX_SLOTS,
        [
            "recovery_generation",
            "last_checkpoint_height",
            "rules_schedule"
        ]
        .map(slot)
    );
    let anchor_slots: Vec<u64> = list(&inbox["anchor_slots"]).iter().map(parse).collect();
    assert_eq!(anchor_slots, ANCHOR_INBOX_SLOTS);
    for record in list(&inbox["generation_slots"]) {
        assert_eq!(
            hashes(&record["slots"]),
            origin_slots(parse(&record["generation"])),
            "generation {}",
            record["generation"]
        );
    }
}

#[test]
fn generation_records_match() {
    for record in list(&VECTORS["generation_words"]) {
        let fallback = list(&VECTORS["fallback_keys"]["accepted"])
            .iter()
            .find(|keys| keys["hash"] == record["fallback_keys_hash"])
            .map(|keys| hex::decode(text(&keys["event"]["data"])).unwrap())
            .map(|data| FallbackKeys::from_abi(&data).unwrap())
            .unwrap();
        let expected = GenerationRecord {
            start_height: parse(&record["start_height"]),
            l1_number: parse(&record["l1_block_number"]),
            l1_timestamp: parse(&record["l1_timestamp"]),
            fallback_keys_hash: parse(&record["fallback_keys_hash"]),
            max_anchor_age: parse(&record["max_anchor_age"]),
        };
        // The storage order of the five words of a slot 258 record.
        let words = [
            U256::from(expected.start_height),
            U256::from(expected.l1_number),
            U256::from(expected.l1_timestamp),
            expected.fallback_keys_hash.into(),
            U256::from(expected.max_anchor_age),
        ];
        assert_eq!(
            authenticate_origin(&words, expected.start_height, &fallback).unwrap(),
            expected,
            "generation {}",
            record["generation"]
        );
    }
}
