//! Run with each guest manifest so Cargo resolves the guest's actual collection patches.
use alloy_primitives::{b256, map::B256Map, Address, Bytes, B256, U256};
use reth_trie_common::{HashedPostState, HashedStorage};
use revm::{
    context::journal::warm_addresses::WarmAddresses,
    database::states::{
        BundleState, CacheState, PlainAccount, StorageWithOriginalValues, TransitionState,
    },
    state::{EvmState, EvmStorage, TransientStorage},
};
use std::collections::{BTreeMap, BTreeSet};

fn ordered<K: Ord, V>(_: &BTreeMap<K, V>) {}

#[test]
fn trie_nodes_and_post_state_stay_ordered_through_sorting() {
    ordered(&B256Map::<Bytes>::default());

    let address = B256::repeat_byte(7);
    let slots = [
        (B256::repeat_byte(0xff), U256::ONE),
        (B256::ZERO, U256::MAX),
        (B256::repeat_byte(0xff), U256::ZERO),
    ];
    let state = HashedPostState::from_hashed_storage(address, HashedStorage::from_iter(slots));
    ordered(&state.accounts);
    ordered(&state.storages);
    ordered(&state.storages[&address].storage);

    let sorted = state.into_sorted();
    ordered(&sorted.storages);
    assert_eq!(
        sorted.storages[&address].storage_slots,
        [slots[1], slots[2]]
    );
}

#[test]
fn revm_uses_ordered_maps_for_transaction_and_block_state() {
    // Check the consuming types as well as the aliases. An unused Cargo patch must fail here.
    ordered(&EvmState::default());
    ordered(&EvmStorage::default());
    ordered(&CacheState::default().accounts);
    ordered(&CacheState::default().contracts);
    ordered(&PlainAccount::default().storage);
    ordered(&TransitionState::default().transitions);
    ordered(&StorageWithOriginalValues::default());
    ordered(&BundleState::default().state);
    ordered(&BundleState::default().contracts);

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
fn access_list_storage_is_ordered_and_resets_between_transactions() {
    let address = Address::repeat_byte(0x11);
    let keys = BTreeSet::from([U256::MAX, U256::ONE]);
    let mut warm = WarmAddresses::new();
    warm.set_access_list([(address, keys)].into_iter().collect());
    let _: &BTreeMap<_, _> = warm.access_list();
    assert!(warm.is_warm(&address));
    assert!(warm.is_storage_warm(&address, &U256::ONE));
    assert!(!warm.is_storage_warm(&address, &U256::ZERO));
    warm.clear_coinbase_and_access_list();
    assert!(!warm.is_warm(&address));
    assert!(!warm.is_storage_warm(&address, &U256::ONE));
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
fn mainnet_proposal_matches_the_unpatched_commitment_in_either_witness_order() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json"
    );
    let mut input: raiko2_primitives_shasta::GuestInput =
        serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    // In debug builds, replaying a complete proposal exceeds the default test thread stack.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let expected =
                b256!("459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941");
            let prove = raiko2_guest_common::prove_shasta_proposal;
            assert_eq!(prove(&input).unwrap(), expected);

            for block in &mut input.witnesses {
                block.witness.state_indices.reverse();
            }
            assert_eq!(prove(&input).unwrap(), expected);
        })
        .unwrap()
        .join()
        .unwrap();
}
