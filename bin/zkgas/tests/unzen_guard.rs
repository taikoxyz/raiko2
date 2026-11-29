mod common;

use std::{fs, path::Path, process::Command};

use alethia_reth_evm::zk_gas::pricing::{FIXED_POINT_SCALE, ZkGasModel};
use raiko2_zkgas_trace::{
    BlockWorkloadQuote, EcmulSemanticCountersSnapshot, ExecutionProfile, NodeBlockWorkloadQuote,
    NodePricingBreakdownSnapshot, NodeProposalWorkloadQuote, NodeSemanticCountersSnapshot,
    ProposalWorkloadQuote, ProveBlockWorkloadQuote, ProveProposalWorkloadQuote,
};
use serde_json::{Value, json};
use zkgas::{
    contracts::{
        ChainIdentityV1, CompleteQuoteV1, ExecutableIdentity, FailedQuoteV1, FailureV1,
        ForkSegmentV1, InputSourceV1, ProposalIdentityV1, QuoteKey, QuoteRowV1,
    },
    identity::sha256_hex,
};

const MODEL: &str = "80160649d7d29a85879cd9524b35c271a4b8638f64de94eef91d016e56121cf8";
const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn complete_quote() -> QuoteRowV1 {
    let public_output = format!("0x{DIGEST}").parse().unwrap();
    let source_profile = ExecutionProfile::EvmGasOnly;
    let block = |index: usize| {
        let scaled = (10 + index as i128) * FIXED_POINT_SCALE + 1;
        let pgu = 11 + index as u128;
        BlockWorkloadQuote {
            block_index: index,
            block_number: 100 + index as u64,
            node: NodeBlockWorkloadQuote {
                unzen_zkgas: 25,
                pricing: NodePricingBreakdownSnapshot {
                    access_list_items: 2,
                    access_list_construction_pairs: 1,
                    access_list_construction_other_pairs: 2,
                    access_list_address_pairs: 1,
                    storage_journal_work_units: 3,
                    account_journal_work_units: 4,
                    account_cache_work_units: 5,
                    storage_transition_work_units: 6,
                    operations_scaled: scaled,
                    known_subtotal_scaled: scaled,
                    known_subtotal_pgu: pgu,
                    ..Default::default()
                },
                semantic_counters: Some(NodeSemanticCountersSnapshot {
                    ecmul: Some(EcmulSemanticCountersSnapshot {
                        successful_calls: 1,
                        successful_native_gas: 6_000,
                        successful_scalar_work_units: 3,
                        failed_calls: 1,
                        failed_native_gas: 10_000,
                    }),
                    diagnostic: None,
                    access_list_raw_storage_keys: Some(3),
                }),
            },
            prove: ProveBlockWorkloadQuote {
                code_preparation: Default::default(),
                input_transaction_count: 2,
                consumed_candidate_count: 2,
                attempted_transaction_count: 2,
                authorization_validations: 0,
                access_list_items: 3,
                true_unattempted_transactions: 0,
                committed_payload: Default::default(),
                exact_resources: Default::default(),
                mpt: Default::default(),
                pricing: Default::default(),
            },
        }
    };
    let mut row = QuoteRowV1::Complete(Box::new(CompleteQuoteV1 {
        schema_version: 1,
        execution_profile: source_profile,
        key: QuoteKey {
            corpus_id: "corpus".into(),
            sample_id: "sample".into(),
            guest_input_sha256: DIGEST.into(),
        },
        executable: ExecutableIdentity {
            sha256: DIGEST.into(),
            package_version: "test".into(),
            source_revision: None,
            dirty: None,
        },
        input_source: InputSourceV1::Single {
            descriptor_sha256: DIGEST.into(),
        },
        guest_input_byte_length: 12,
        metadata: None,
        proposal: ProposalIdentityV1 {
            proposal_id: 17,
            chain: ChainIdentityV1 {
                name: "sample-chain".into(),
                chain_id: 167000,
            },
            proof_carry_chain_id: 167000,
            proof_carry_proposal_id: 17,
            witness_chain_spec_sha256: vec![DIGEST.into(); 2],
            first_block: 100,
            last_block: 101,
            block_count: 2,
            public_output: format!("0x{DIGEST}"),
            fork_segments: vec![ForkSegmentV1 {
                fork: "UNZEN".into(),
                first_block: 100,
                last_block: 101,
            }],
        },
        prediction_unit: "sp1_pgu".into(),
        prediction_surface: "prove".into(),
        calibration_profile: MODEL.into(),
        quote: ProposalWorkloadQuote {
            schema_version: 1,
            execution_profile: source_profile,
            model_id: MODEL.into(),
            guest_input_sha256: DIGEST.into(),
            guest_input_bincode_length: 12,
            public_output,
            blocks: vec![block(0), block(1)],
            node: NodeProposalWorkloadQuote {
                unzen_zkgas_sum: 50,
                block_local_known_scaled: 21 * FIXED_POINT_SCALE + 2,
                block_local_known_pgu: 22,
                sum_of_block_known_pgu: 23,
            },
            prove: serde_json::from_value::<ProveProposalWorkloadQuote>(json!({
                "selectors": {
                    "payload": {"total_transaction_count":2,"canonical_transaction_bytes":12,"nonempty_payload_transactions":0},
                    "true_unattempted_transactions":0,
                    "blobs":{"source_blob_counts":[1],"proposal_blob_hash_count":1,"provider_blob_count":1,"provider_commitment_count":1,"provider_proof_count":1},
                    "parent_mpt":raiko2_zkgas_trace::MptSelectorsSnapshot::default()
                },
                "block_local_scaled":0, "block_local_pgu":0, "sum_of_block_local_pgu":0,
                "proposal_once":raiko2_zkgas_trace::PricingBreakdownSnapshot::default(),
                "proposal_once_pgu":0, "total_scaled":0, "total_pgu":0
            }))
            .unwrap(),
        },
    }));
    let QuoteRowV1::Complete(complete) = &mut row else {
        unreachable!()
    };
    for block in &mut complete.quote.blocks {
        let node = &mut block.node.pricing;
        node.access_list_scaled = ZkGasModel
            .price_access_list_items(node.access_list_items)
            .unwrap();
        node.access_list_construction_scaled = ZkGasModel
            .price_access_list_construction_pairs(node.access_list_construction_pairs)
            .unwrap();
        node.access_list_construction_other_scaled = ZkGasModel
            .price_access_list_construction_other_pairs(node.access_list_construction_other_pairs)
            .unwrap();
        node.access_list_address_scaled = ZkGasModel
            .price_access_list_address_pairs(node.access_list_address_pairs)
            .unwrap();
        node.storage_journal_scaled = ZkGasModel
            .price_storage_journal_work(node.storage_journal_work_units)
            .unwrap();
        node.account_journal_scaled = ZkGasModel
            .price_account_journal_work(node.account_journal_work_units)
            .unwrap();
        node.account_cache_scaled = ZkGasModel
            .price_account_cache_work(node.account_cache_work_units)
            .unwrap();
        node.storage_transition_scaled = ZkGasModel
            .price_storage_transition_work(node.storage_transition_work_units)
            .unwrap();
        node.known_subtotal_scaled += node.access_list_scaled
            + node.access_list_construction_scaled
            + node.access_list_construction_other_scaled
            + node.access_list_address_scaled
            + node.storage_journal_scaled
            + node.account_journal_scaled
            + node.account_cache_scaled
            + node.storage_transition_scaled;
        node.known_subtotal_pgu = u128::try_from(
            (node.known_subtotal_scaled + FIXED_POINT_SCALE - 1) / FIXED_POINT_SCALE,
        )
        .unwrap();
    }
    complete.quote.node.block_local_known_scaled = complete
        .quote
        .blocks
        .iter()
        .map(|block| block.node.pricing.known_subtotal_scaled)
        .sum();
    complete.quote.node.block_local_known_pgu = u128::try_from(
        (complete.quote.node.block_local_known_scaled + FIXED_POINT_SCALE - 1) / FIXED_POINT_SCALE,
    )
    .unwrap();
    complete.quote.node.sum_of_block_known_pgu = complete
        .quote
        .blocks
        .iter()
        .map(|block| block.node.pricing.known_subtotal_pgu)
        .sum();
    row
}

fn failed_quote() -> QuoteRowV1 {
    let QuoteRowV1::Complete(complete) = complete_quote() else {
        unreachable!();
    };
    QuoteRowV1::Failed(Box::new(FailedQuoteV1 {
        schema_version: 1,
        execution_profile: complete.execution_profile,
        corpus_id: complete.key.corpus_id,
        sample_id: complete.key.sample_id,
        verified_key: None,
        observed_guest_input_sha256: None,
        observed_guest_input_byte_length: None,
        executable: complete.executable,
        input_source: complete.input_source,
        metadata: None,
        failure: FailureV1 {
            code: "replay_failure".into(),
            message: "test failure".into(),
        },
    }))
}

fn cli() -> Command {
    Command::new(option_env!("CARGO_BIN_EXE_zkgas-unzen-guard").expect("guard CLI is registered"))
}

fn run(quotes: &Path, output: &Path, profile: &str) -> std::process::Output {
    cli()
        .arg("--quotes")
        .arg(quotes)
        .arg("--output")
        .arg(output)
        .args(["--profile", profile])
        .output()
        .unwrap()
}

#[test]
fn reprices_each_block_and_keeps_node_pgu_and_source_identity() {
    let dir = tempfile::tempdir_in(common::trusted_temp_root()).unwrap();
    let quotes = dir.path().join("quotes.jsonl");
    let input = serde_json::to_vec(&complete_quote()).unwrap();
    fs::write(&quotes, [&input[..], b"\r\n"].concat()).unwrap();

    for (profile, per_block, linear) in [
        ("linear-key", 4_481_440, 2_757_220),
        ("pair-aware", 1_740_604, 16_384),
    ] {
        let output = dir.path().join(format!("{profile}.jsonl"));
        let run_result = run(&quotes, &output, profile);
        assert!(run_result.status.success(), "{run_result:?}");
        let bytes = fs::read(&output).unwrap();
        let row: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(row["key"]["sample_id"], "sample");
        assert_eq!(row["public_output"], format!("0x{DIGEST}"));
        assert_eq!(row["source_quote_sha256"], sha256_hex(&input));
        assert_eq!(row["source_model_id"], MODEL);
        assert_eq!(row["source_execution_profile"], "evm-gas-only");
        assert_eq!(row["profile"], profile);
        assert_eq!(row["collection_mode"], "reused_full_shadow");
        assert_eq!(row["scope"], "node_committed");
        assert_eq!(row["unit"], "sp1_pgu_equivalent");
        assert_eq!(row["blocks"][0]["block_number"], 100);
        assert_eq!(row["blocks"][1]["block_number"], 101);
        let QuoteRowV1::Complete(source) = complete_quote() else {
            unreachable!()
        };
        assert_eq!(
            row["blocks"][0]["full_model_node_pgu"],
            source.quote.blocks[0]
                .node
                .pricing
                .known_subtotal_pgu
                .to_string()
        );
        let first = &row["blocks"][0]["breakdown"];
        assert_eq!(first["raw_unzen"], 25);
        assert_eq!(first["converted_unzen_pgu_equivalent"], 100);
        assert_eq!(first["ecmul_pgu_equivalent"], 1_718_808);
        assert_eq!(first["access_list_linear_pgu_equivalent"], linear);
        assert_eq!(first["access_list_pairs_pgu_equivalent"], 704);
        assert_eq!(first["containers_pgu_equivalent"], 4_608);
        assert_eq!(first["total_pgu_equivalent"], per_block);
        assert_eq!(row["blocks"][0]["stages"]["calibrated_unzen"], 100);
        assert_eq!(row["blocks"][0]["stages"]["ecmul"], 1_718_908);
        assert_eq!(
            row["blocks"][0]["stages"]["access_list_linear"],
            per_block - 5_312
        );
        assert_eq!(
            row["blocks"][0]["stages"]["access_list_pairs"],
            per_block - 4_608
        );
        assert_eq!(row["blocks"][0]["stages"]["container"], per_block);
        assert_eq!(
            row["sum_of_block_stages"]["container"],
            (2 * per_block).to_string()
        );
        assert_eq!(row["sum_of_block_stages"]["calibrated_unzen"], "200");
        assert_eq!(row["raw_unzen_sum"], "50");
        assert_eq!(
            row["full_model_sum_of_block_node_pgu"],
            source.quote.node.sum_of_block_known_pgu.to_string()
        );

        assert!(run(&quotes, &output, profile).status.success());
        assert_eq!(fs::read(&output).unwrap(), bytes);
    }

    let output = dir.path().join("linear-key.jsonl");
    let bytes = fs::read(&output).unwrap();
    assert!(!run(&quotes, &output, "pair-aware").status.success());
    assert_eq!(fs::read(output).unwrap(), bytes);
}

#[test]
fn profile_must_be_explicit() {
    let dir = tempfile::tempdir_in(common::trusted_temp_root()).unwrap();
    let output = dir.path().join("output.jsonl");
    let result = cli()
        .arg("--quotes")
        .arg(dir.path().join("does-not-exist.jsonl"))
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("--profile"));
    assert!(!output.exists());
}

#[test]
fn failed_later_row_does_not_publish_a_valid_prefix() {
    let dir = tempfile::tempdir_in(common::trusted_temp_root()).unwrap();
    let quotes = dir.path().join("quotes.jsonl");
    let output = dir.path().join("output.jsonl");
    let valid = serde_json::to_vec(&complete_quote()).unwrap();
    let failed = serde_json::to_vec(&failed_quote()).unwrap();
    fs::write(&quotes, [&valid[..], b"\n", &failed, b"\n"].concat()).unwrap();

    let result = run(&quotes, &output, "linear-key");
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("line 2") && stderr.contains("replay_failure"),
        "{stderr}"
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn rejects_incomplete_semantics_mismatched_topology_and_unrepresentable_work() {
    let dir = tempfile::tempdir_in(common::trusted_temp_root()).unwrap();
    let quotes = dir.path().join("quotes.jsonl");
    let output = dir.path().join("output.jsonl");
    let complete = serde_json::to_value(complete_quote()).unwrap();
    let first = "/quote/blocks/0";
    for (suffix, value, expected) in [
        ("/node/semantic_counters", Value::Null, "semantic counters"),
        ("/node/semantic_counters/ecmul", Value::Null, "ECMUL"),
        (
            "/node/semantic_counters/diagnostic",
            json!("native_gas_accounting"),
            "diagnostic",
        ),
        (
            "/node/semantic_counters/access_list_raw_storage_keys",
            Value::Null,
            "raw access-list",
        ),
        (
            "/node/semantic_counters/ecmul/successful_calls",
            json!(2),
            "native gas/count",
        ),
        (
            "/node/semantic_counters/ecmul/successful_scalar_work_units",
            json!(508),
            "scalar work/count",
        ),
        (
            "/node/semantic_counters/ecmul/failed_calls",
            json!(0),
            "without a call",
        ),
        ("/block_index", json!(1), "block index"),
        (
            "/node/pricing/storage_journal_work_units",
            json!(4),
            "storage journal work price mismatch",
        ),
        (
            "/node/pricing/storage_journal_work_units",
            json!(1_000_000_000_001_u64),
            "selector domain",
        ),
        (
            "/node/pricing/storage_journal_work_units",
            json!(u128::from(u64::MAX) + 1),
            "invalid number",
        ),
        (
            "/node/pricing/storage_journal_work_units",
            json!(u64::MAX),
            "selector domain",
        ),
    ] {
        let mut body = complete.clone();
        *body.pointer_mut(&format!("{first}{suffix}")).unwrap() = value;
        fs::write(&quotes, serde_json::to_vec(&body).unwrap()).unwrap();
        let result = run(&quotes, &output, "pair-aware");
        assert!(!result.status.success(), "{suffix}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(expected), "{suffix}: {stderr}");
        assert!(!output.exists());
    }

    for (pointer, value, expected) in [
        ("/quote/model_id", json!("another-model"), "model identity"),
        (
            "/quote/execution_profile",
            json!("legacy-unzen"),
            "execution profile",
        ),
        ("/proposal/fork_segments/0/fork", json!("SHASTA"), "UNZEN"),
        (
            "/quote/node/unzen_zkgas_sum",
            json!("49"),
            "unzen proposal sum",
        ),
        (
            "/quote/node/sum_of_block_known_pgu",
            json!("22"),
            "node block pgu sum",
        ),
    ] {
        let mut body = complete.clone();
        *body.pointer_mut(pointer).unwrap() = value;
        fs::write(&quotes, serde_json::to_vec(&body).unwrap()).unwrap();
        let result = run(&quotes, &output, "linear-key");
        assert!(!result.status.success(), "{pointer}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(expected), "{pointer}: {stderr}");
        assert!(!output.exists());
    }
}

#[test]
fn rejects_oversized_record_before_decoding() {
    let dir = tempfile::tempdir_in(common::trusted_temp_root()).unwrap();
    let quotes = dir.path().join("quotes.jsonl");
    let output = dir.path().join("output.jsonl");
    fs::write(&quotes, vec![b' '; 4 * 1024 * 1024 + 1]).unwrap();

    let result = run(&quotes, &output, "pair-aware");
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("record byte limit"), "{stderr}");
    assert!(!output.exists());
}

#[test]
fn native_collector_rejects_fifo_without_waiting_for_a_writer() {
    let dir = tempfile::tempdir_in(common::trusted_temp_root()).unwrap();
    let fifo = dir.path().join("input.fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let result = Command::new("timeout")
        .arg("3s")
        .arg(env!("CARGO_BIN_EXE_zkgas-unzen-guard-native"))
        .arg("--input-bincode")
        .arg(&fifo)
        .args([
            "--collector",
            "disabled",
            "--execution-profile",
            "evm-gas-only",
        ])
        .arg("--output")
        .arg(dir.path().join("out.json"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_ne!(
        result.status.code(),
        Some(124),
        "FIFO input blocked before validation"
    );
    assert!(String::from_utf8_lossy(&result.stderr).contains("bounded regular file"));
}
