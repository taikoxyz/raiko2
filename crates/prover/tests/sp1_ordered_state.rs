//! Replay the shared mainnet fixture through the checked-in SP1 guest.
#![cfg(feature = "sp1")]

use alloy_primitives::b256;
use raiko2_primitives_shasta::GuestInput;
use sp1_sdk::{
    SP1Stdin,
    blocking::{LightProver, Prover},
};
use std::{fs, path::Path};

#[test]
fn proposal_41455_preserves_the_commitment_within_the_sp1_baseline() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packet = fs::read(root.join(
        "tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json",
    ))
    .unwrap();
    let input: GuestInput = serde_json::from_slice(&packet).unwrap();
    let mut stdin = SP1Stdin::new();
    stdin.write(&input);
    let elf = fs::read(root.join("crates/guests/elf/sp1_shasta_proposal.elf")).unwrap();
    let (values, report) = LightProver::new()
        .execute(elf.into(), stdin)
        .calculate_gas(true)
        .run()
        .unwrap();

    assert_eq!(report.exit_code, 0);
    let expected = b256!("459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941");
    assert_eq!(values.as_slice(), expected.as_slice());
    let pgu = report.gas().expect("SP1 gas estimation enabled");
    assert!(
        (1..=774_653_535).contains(&pgu),
        "proposal 41455 used {pgu} PGU"
    );
}
