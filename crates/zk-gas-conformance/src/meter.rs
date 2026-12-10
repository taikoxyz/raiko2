//! Runs taiko-mono's Lean-generated meter vectors through alethia-reth's production
//! `ZkGasMeter`, as locked by this workspace.
//!
//! Port of alethia-reth's `crates/evm/src/zk_gas/meter_vectors.rs`. Lean owns every expectation;
//! this module only asserts.

use std::collections::BTreeSet;

use alethia_reth_evm::zk_gas::{
    meter::{ZkGasMeter, ZkGasOutcome},
    schedule::ZkGasSchedule,
    unzen::UNZEN_ZK_GAS_SCHEDULE,
};
use alloy_primitives::Address;
use serde::{Deserialize, Deserializer, de};

use crate::corpus::hex_u64;

/// File name of the meter corpus inside the corpus directory.
pub const METER_FILE: &str = "meter-vectors.json";

/// The meter corpus.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MeterCorpus {
    /// Must be 1.
    schema_version: u64,
    /// Must be `unzen`.
    schedule: String,
    /// The vectors.
    vectors: Vec<MeterVector>,
}

/// One action sequence on a fresh meter.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MeterVector {
    /// Unique id.
    id: String,
    /// Block limit replacing the Unzen one.
    #[serde(deserialize_with = "hex_u64")]
    block_limit: u64,
    /// Meter calls in order.
    actions: Vec<MeterAction>,
    /// The meter's state after each action.
    expected: Vec<MeterSnapshot>,
}

/// One meter call.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum MeterAction {
    /// `charge_opcode(op, gas)`.
    Opcode {
        /// Opcode.
        op: u8,
        /// Raw gas.
        #[serde(deserialize_with = "hex_u64")]
        gas: u64,
    },
    /// `charge_spawn_opcode(op)`.
    Spawn {
        /// One of the six spawn opcodes.
        op: u8,
    },
    /// `charge_precompile(address, gas)`.
    Precompile {
        /// Lowercase precompile address.
        #[serde(deserialize_with = "precompile_address")]
        address: Address,
        /// Raw gas.
        #[serde(deserialize_with = "hex_u64")]
        gas: u64,
    },
    /// `charge_tx_intrinsic()`.
    Intrinsic {},
    /// `commit_transaction()`.
    Commit {},
    /// `reset_transaction()`.
    Reset {},
}

/// The meter's verdict and totals after one action.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct MeterSnapshot {
    /// Whether the call succeeded.
    ok: bool,
    /// In-flight tx zk gas.
    #[serde(deserialize_with = "hex_u64")]
    tx_zk: u64,
    /// Committed block zk gas.
    #[serde(deserialize_with = "hex_u64")]
    block_zk: u64,
}

/// Parses a lowercase 20-byte hex address.
fn precompile_address<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Address, D::Error> {
    let value = String::deserialize(deserializer)?;
    if value.len() != 42
        || !value.starts_with("0x")
        || !value[2..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(de::Error::custom(
            "expected lowercase 20-byte precompile address",
        ));
    }
    value.parse().map_err(de::Error::custom)
}

/// The corpus schema's spawn opcodes: CREATE, CALL, CALLCODE, DELEGATECALL, CREATE2, STATICCALL.
const fn is_spawn_opcode(op: u8) -> bool {
    matches!(op, 0xf0 | 0xf1 | 0xf2 | 0xf4 | 0xf5 | 0xfa)
}

/// Parses and validates the meter corpus text.
fn parse_meter_json(text: &str) -> Result<MeterCorpus, String> {
    let corpus: MeterCorpus = serde_json::from_str(text).map_err(|err| err.to_string())?;
    if corpus.schema_version != 1 {
        return Err(format!(
            "unsupported meter schema version {}",
            corpus.schema_version
        ));
    }
    if corpus.schedule != "unzen" {
        return Err(format!("unsupported meter schedule {}", corpus.schedule));
    }
    if corpus.vectors.is_empty() {
        return Err("meter corpus must contain at least one vector".to_owned());
    }
    let mut ids = BTreeSet::new();
    for vector in &corpus.vectors {
        if vector.id.is_empty() || !ids.insert(&vector.id) {
            return Err(format!(
                "empty or duplicate meter vector id {:?}",
                vector.id
            ));
        }
        if vector.actions.is_empty() || vector.actions.len() != vector.expected.len() {
            return Err(format!(
                "{}: nonempty actions and equal-length expected arrays required",
                vector.id
            ));
        }
        for (index, action) in vector.actions.iter().enumerate() {
            if let MeterAction::Spawn { op } = action
                && !is_spawn_opcode(*op)
            {
                return Err(format!(
                    "{}: action {index}: invalid spawn opcode {op:#x}",
                    vector.id
                ));
            }
        }
    }
    Ok(corpus)
}

/// Runs every vector of the meter corpus `text` through the production meter.
///
/// Returns the number of vectors checked.
///
/// # Errors
///
/// Fails on a malformed corpus and on the first action whose verdict or totals differ from
/// Lean's, naming the vector and the action.
pub fn check_meter_json(text: &str) -> Result<usize, String> {
    let corpus = parse_meter_json(text)?;
    for vector in &corpus.vectors {
        let schedule = ZkGasSchedule {
            block_limit: vector.block_limit,
            ..UNZEN_ZK_GAS_SCHEDULE
        };
        let mut meter = ZkGasMeter::new(&schedule);
        for (index, (action, expected)) in vector.actions.iter().zip(&vector.expected).enumerate() {
            let result = match action {
                MeterAction::Opcode { op, gas } => meter.charge_opcode(*op, *gas),
                MeterAction::Spawn { op } => meter.charge_spawn_opcode(*op),
                MeterAction::Precompile { address, gas } => meter.charge_precompile(address, *gas),
                MeterAction::Intrinsic {} => meter.charge_tx_intrinsic(),
                MeterAction::Commit {} => meter.commit_transaction(),
                MeterAction::Reset {} => {
                    meter.reset_transaction();
                    Ok(())
                }
            };
            let actual = MeterSnapshot {
                ok: result != Err(ZkGasOutcome::LimitExceeded),
                tx_zk: meter.tx_zk_gas_used(),
                block_zk: meter.block_zk_gas_used(),
            };
            if actual != *expected {
                return Err(format!(
                    "{}: action {index} {action:?}: expected {expected:?}, got {actual:?}",
                    vector.id
                ));
            }
        }
    }
    Ok(corpus.vectors.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADD_CORPUS: &str = r#"{
      "schema_version": 1,
      "schedule": "unzen",
      "vectors": [{
        "id": "add-three",
        "block_limit": "0x39",
        "actions": [{"kind": "opcode", "op": 1, "gas": "0x3"}],
        "expected": [{"ok": true, "tx_zk": "0x39", "block_zk": "0x0"}]
      }]
    }"#;

    #[test]
    fn meter_vectors_accept_literal_add() {
        assert_eq!(check_meter_json(ADD_CORPUS), Ok(1));
    }

    #[test]
    fn meter_vectors_reject_changed_expectations() {
        for (before, after) in [
            (r#""ok": true"#, r#""ok": false"#),
            (r#""tx_zk": "0x39""#, r#""tx_zk": "0x38""#),
            (r#""block_zk": "0x0""#, r#""block_zk": "0x1""#),
        ] {
            let changed = ADD_CORPUS.replace(before, after);
            let err = check_meter_json(&changed).expect_err("altered Lean snapshot must fail");
            assert!(
                err.contains("add-three") && err.contains("action 0"),
                "missing context: {err}"
            );
        }
    }

    #[test]
    fn meter_vectors_reject_malformed_corpus() {
        for text in [
            "",
            "{",
            "null",
            "{}",
            r#"{"schema_version":1,"schedule":"unzen","vectors":[]}"#,
        ] {
            assert!(
                parse_meter_json(text).is_err(),
                "accepted malformed corpus: {text}"
            );
        }
        let base: serde_json::Value = serde_json::from_str(ADD_CORPUS).expect("literal fixture");
        let changes = [
            ("/schema_version", serde_json::json!(2)),
            ("/schedule", serde_json::json!("other")),
            ("/vectors/0/id", serde_json::json!("")),
            ("/vectors/0/block_limit", serde_json::json!("0X39")),
            ("/vectors/0/block_limit", serde_json::json!("0x039")),
            (
                "/vectors/0/block_limit",
                serde_json::json!("0x10000000000000000"),
            ),
            ("/vectors/0/block_limit", serde_json::json!(57)),
            ("/vectors/0/actions", serde_json::json!([])),
            ("/vectors/0/expected", serde_json::json!([])),
            (
                "/vectors/0/actions/0",
                serde_json::json!({"kind": "unknown"}),
            ),
            (
                "/vectors/0/actions/0",
                serde_json::json!({"kind": "opcode", "op": 256, "gas": "0x3"}),
            ),
            (
                "/vectors/0/actions/0",
                serde_json::json!({"kind": "spawn", "op": 1}),
            ),
            (
                "/vectors/0/actions/0",
                serde_json::json!({"kind": "precompile", "address": "0x01", "gas": "0x0"}),
            ),
            (
                "/vectors/0/actions/0",
                serde_json::json!({"kind": "precompile", "address": "0x00000000000000000000000000000000000000AF", "gas": "0x0"}),
            ),
            ("/vectors/0/expected/0/tx_zk", serde_json::json!("0xA")),
            ("/vectors/0/expected/0/block_zk", serde_json::json!("0x00")),
        ];
        for (pointer, value) in changes {
            let mut mutated = base.clone();
            *mutated.pointer_mut(pointer).expect("fixture path") = value;
            assert!(
                parse_meter_json(&mutated.to_string()).is_err(),
                "accepted malformed field {pointer}: {mutated}"
            );
        }
        let mut duplicate = base;
        let vectors = duplicate["vectors"].as_array_mut().expect("vectors");
        vectors.push(vectors[0].clone());
        assert!(
            parse_meter_json(&duplicate.to_string()).is_err(),
            "accepted duplicate vector ids"
        );
    }

    #[test]
    fn meter_vectors_reject_unknown_fields() {
        let base: serde_json::Value = serde_json::from_str(ADD_CORPUS).expect("literal fixture");
        for pointer in [
            "",
            "/vectors/0",
            "/vectors/0/actions/0",
            "/vectors/0/expected/0",
        ] {
            let mut changed = base.clone();
            changed
                .pointer_mut(pointer)
                .and_then(serde_json::Value::as_object_mut)
                .expect("fixture object")
                .insert("extra".to_owned(), serde_json::json!(0));
            assert!(
                parse_meter_json(&changed.to_string()).is_err(),
                "accepted unknown field at {pointer}"
            );
        }
    }
}
