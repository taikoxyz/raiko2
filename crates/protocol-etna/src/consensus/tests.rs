use super::*;
use alloy_primitives::hex;
use etna_core::{key::ConsensusKey, staking::StakingWords};

fn fallback() -> FallbackKeys {
    FallbackKeys::new(alloc::vec![
        ConsensusKey::from_slice(&hex!(
            "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        ))
        .unwrap()
    ])
    .unwrap()
}

#[test]
fn origin_authentication_binds_all_words_and_fallback_list() {
    let keys = fallback();
    let words = [
        U256::from(7),
        U256::from(11),
        U256::from(13),
        U256::from_be_bytes(keys.hash().0),
        U256::from(3600) | (U256::from(7200) << 48),
    ];
    let origin = authenticate_origin(&words, 7, &keys).unwrap();
    assert_eq!(origin.start_height, 7);
    assert_eq!(origin.timing.forced_inclusion_delay, 3600);
    assert_eq!(origin.timing.max_anchor_age, 7200);
    let mut altered = words;
    altered[0] += U256::from(1);
    assert!(authenticate_origin(&altered, 7, &keys).is_err());
    altered = words;
    altered[1] |= U256::from(1) << 200;
    assert!(authenticate_origin(&altered, 7, &keys).is_err());
    altered = words;
    altered[3] = U256::ZERO;
    assert!(authenticate_origin(&altered, 7, &keys).is_err());
}

#[test]
fn snapshot_full_height_and_invalid_records_use_fallback_without_rescaling() {
    let keys = fallback();
    let key = keys.keys()[0];
    let mut snapshot = StakingWords::header_only(U256::from(9), U256::from(100));
    snapshot.records[127] = [
        U256::from_be_slice(&key.as_bytes()[1..]),
        U256::from(key.as_bytes()[0]) | (U256::from(5) << 8),
    ];
    let candidate = derive_signers(9, &snapshot, U256::from(1), keys.hash(), &keys).unwrap();
    assert_eq!(candidate.total_voting_power(), 5);
    snapshot.snapshot_height |= U256::from(1) << 200;
    assert_eq!(
        derive_signers(9, &snapshot, U256::ZERO, keys.hash(), &keys)
            .unwrap()
            .total_voting_power(),
        1
    );
    snapshot.snapshot_height = U256::from(9);
    snapshot.records[127][1] |= U256::from(1) << 80;
    assert_eq!(
        derive_signers(9, &snapshot, U256::ZERO, keys.hash(), &keys)
            .unwrap()
            .total_voting_power(),
        1
    );
    assert!(derive_signers(9, &snapshot, U256::ZERO, B256::ZERO, &keys).is_err());
}

#[test]
fn origin_slots_use_generation_mapping_and_checked_wrapping_offsets() {
    let slots = origin_slots(3);
    let mut encoded = [0u8; 64];
    encoded[..32].copy_from_slice(&U256::from(3).to_be_bytes::<32>());
    encoded[32..].copy_from_slice(&U256::from(290).to_be_bytes::<32>());
    assert_eq!(slots[0], keccak256(encoded));
    assert_eq!(
        U256::from_be_bytes(slots[4].0),
        U256::from_be_bytes(slots[0].0).wrapping_add(U256::from(4))
    );
}

/// The fifth word is canonical packed uint48 timing, not optional metadata.
#[test]
fn origin_timing_enforces_canonical_widths_and_shared_generation_bounds() {
    let keys = fallback();
    let mut words = [
        U256::from(7),
        U256::from(11),
        U256::from(13),
        U256::from_be_bytes(keys.hash().0),
        U256::ZERO,
    ];
    for (delay, age) in [(1u64, 1152u64), (UINT48_MAX, UINT48_MAX)] {
        words[4] = U256::from(delay) | (U256::from(age) << 48);
        let actual = authenticate_origin(&words, 7, &keys).unwrap();
        assert_eq!(actual.timing.forced_inclusion_delay, delay);
        assert_eq!(actual.timing.max_anchor_age, age);
    }
    for invalid in [
        U256::ZERO,
        U256::from(1152) << 48,
        U256::from(1) | (U256::from(1151) << 48),
        U256::from(1) | (U256::from(1152) << 48) | (U256::from(1) << 96),
        U256::MAX,
    ] {
        words[4] = invalid;
        assert!(authenticate_origin(&words, 7, &keys).is_err());
    }
}
