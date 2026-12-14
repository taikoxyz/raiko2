//! Run with each guest manifest so Cargo resolves the guest's actual revm patch.
use alloy_primitives::{b256, Address, U256};
use revm::{
    database::states::{
        BundleState, CacheState, PlainAccount, StorageWithOriginalValues, TransitionState,
    },
    state::{EvmState, EvmStorage, TransientStorage},
};
use std::collections::BTreeMap;

#[test]
fn revm_uses_ordered_maps_for_transaction_and_block_state() {
    // Check the consuming types as well as the aliases. An unused Cargo patch must fail here.
    fn ordered<K: Ord, V>(_: &BTreeMap<K, V>) {}

    ordered(&EvmState::default());
    ordered(&EvmStorage::default());
    ordered(&CacheState::default().accounts);
    ordered(&PlainAccount::default().storage);
    ordered(&TransitionState::default().transitions);
    ordered(&StorageWithOriginalValues::default());
    ordered(&BundleState::default().state);

    let mut transient = TransientStorage::default();
    transient.insert_value(Address::ZERO, U256::ONE, U256::MAX);
    ordered(&transient.0);
    ordered(&transient[&Address::ZERO]);
    assert_eq!(
        transient.remove_value(Address::ZERO, U256::ONE),
        Some(U256::MAX)
    );
    assert_eq!(transient.get_value(Address::ZERO, U256::ONE), U256::ZERO);
}

#[test]
fn repeated_slots_keep_the_last_update_and_drain_once() {
    let mut slots = PlainAccount::default().storage;
    slots.reserve(4);
    slots.insert(U256::MAX, U256::ONE);
    slots.entry(U256::ZERO).or_insert(U256::MAX);
    assert_eq!(slots.insert(U256::MAX, U256::ZERO), Some(U256::ONE));
    let drained: Vec<_> = slots.drain().collect();
    assert_eq!(drained, [(U256::ZERO, U256::MAX), (U256::MAX, U256::ZERO)]);
    assert!(slots.is_empty());
    slots.extend(drained);
    assert_eq!(
        slots.into_keys().collect::<Vec<_>>(),
        [U256::ZERO, U256::MAX]
    );
}

#[test]
fn mainnet_proposal_matches_the_unpatched_guest_commitment() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json"
    );
    let input = serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    // In debug builds, replaying a complete proposal exceeds the default test thread stack.
    let commitment = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || raiko2_guest_common::prove_shasta_proposal(&input).unwrap())
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(
        commitment,
        b256!("459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941")
    );
}
