//! Regression test: the shared Shasta GuestInput fixture must bincode roundtrip.
use raiko2_primitives_shasta::GuestInput;

#[test]
fn guest_input_json_to_bincode_roundtrip_shared_fixture() -> Result<(), Box<dyn std::error::Error>>
{
    // Keep this test pinned to the repo's shared Shasta fixture so we catch any newly introduced
    // non-bincode-compatible custom serde early (before SP1 runtime).
    let json = include_str!(
        "../../../tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json"
    );
    let input: GuestInput = serde_json::from_str(json)?;

    let bytes = bincode::serialize(&input)?;
    let decoded: GuestInput = bincode::deserialize_from(bytes.as_slice())?;

    // Ensure the encoding is stable (helps catch accidental config-dependent encoding).
    assert!(
        bincode::serialize(&decoded)? == bytes,
        "bincode bytes changed after roundtrip"
    );
    Ok(())
}
