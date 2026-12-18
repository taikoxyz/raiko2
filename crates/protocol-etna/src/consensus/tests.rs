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
        U256::from(7200),
    ];
    let origin = authenticate_origin(&words, 7, &keys).unwrap();
    assert_eq!(origin.start_height, 7);
    assert_eq!(origin.max_anchor_age, 7200);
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
    encoded[32..].copy_from_slice(&U256::from(258).to_be_bytes::<32>());
    assert_eq!(slots[0], keccak256(encoded));
    assert_eq!(
        U256::from_be_bytes(slots[4].0),
        U256::from_be_bytes(slots[0].0).wrapping_add(U256::from(4))
    );
}

/// The fifth word is a single uint48 anchor age limit, not optional metadata.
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
    for age in [MIN_MAX_ANCHOR_AGE, UINT48_MAX] {
        words[4] = U256::from(age);
        let actual = authenticate_origin(&words, 7, &keys).unwrap();
        assert_eq!(actual.max_anchor_age, age);
    }
    for invalid in [
        U256::ZERO,
        U256::from(MIN_MAX_ANCHOR_AGE - 1),
        U256::from(UINT48_MAX + 1),
        U256::from(3600) | (U256::from(7200) << 48), // legacy packed timing
        U256::MAX,
    ] {
        words[4] = invalid;
        assert!(authenticate_origin(&words, 7, &keys).is_err());
    }
}

#[test]
fn reference_opens_the_start_once_and_rejects_missing_or_extra_words() {
    let zero = origin_slots(0);
    assert_eq!(reference_origin_slots(0), zero);
    let current = origin_slots(3);
    let slots = reference_origin_slots(3);
    assert_eq!(slots[..5], current);
    assert_eq!(slots[5..], zero[..2]);

    let mut words = [U256::ZERO; 7];
    words[0] = U256::from(42);
    words[1] = U256::from(70);
    words[5] = U256::from(12);
    words[6] = U256::from(32);
    assert_eq!(reference_origin(0, &words[..5]).unwrap().1, 42);
    assert_eq!(reference_origin(3, &words).unwrap().1, 12);
    assert!(reference_origin(0, &words).is_err());
    assert!(reference_origin(3, &words[..5]).is_err());
    assert!(reference_origin(3, &words[..6]).is_err());
    words[1] = U256::ZERO;
    assert!(reference_origin(0, &words[..5]).is_err());
    words[1] = U256::from(UINT48_MAX) + U256::ONE;
    assert!(reference_origin(0, &words[..5]).is_err());
}
