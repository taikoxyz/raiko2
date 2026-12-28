//! Run with each guest manifest so Cargo resolves the guest's actual collection patches.
use alloy_primitives::{b256, map::B256Map, Address, Bytes, B256, U256};
use evm2::{
    block::bundle_state::{BundleState, PlainAccount, StorageWithOriginalValues, TransitionState},
    evm::{AccountStorageCache, Bal, BlockAccessIndex, Cache, EmptyDB, PrewarmSet, State},
    AccountInfo, PendingState, StorageKeyMap,
};
use reth_trie_common::{HashedPostState, HashedStorage};
use std::collections::BTreeMap;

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
fn evm2_uses_ordered_maps_for_transaction_and_block_state() {
    // Check the consuming types as well as the aliases. An unused Cargo patch must fail here.
    ordered(&Cache::default().accounts);
    ordered(&Cache::default().contracts);
    ordered(&Cache::default().storage);
    ordered(&AccountStorageCache::default().slots);
    ordered(&StorageKeyMap::<U256>::default());
    ordered(&PlainAccount::default().storage);
    ordered(&TransitionState::default().transitions);
    ordered(&StorageWithOriginalValues::default());
    ordered(&BundleState::default().state);
    ordered(&BundleState::default().contracts);

    ordered(&Bal::new().accounts);
}

#[test]
fn transient_storage_drains_only_the_selected_account_in_slot_order() {
    let mut state = State::new(EmptyDB::default());
    let owner = Address::repeat_byte(1);
    let other = Address::repeat_byte(2);
    state.tstore(&owner, &U256::MAX, &U256::ONE);
    state.tstore(&owner, &U256::ONE, &U256::MAX);
    state.tstore(&other, &U256::ONE, &U256::ONE);
    assert_eq!(
        state.take_transient_storage(&owner),
        [(U256::ONE, U256::MAX), (U256::MAX, U256::ONE)]
    );
    assert_eq!(state.tload(&owner, &U256::ONE), U256::ZERO);
    assert_eq!(state.tload(&other, &U256::ONE), U256::ONE);
}

#[test]
fn access_list_storage_resets_between_transactions() {
    let address = Address::repeat_byte(0x11);
    let mut warm = PrewarmSet::new();
    warm.warm_storage(&address, [U256::MAX, U256::ONE]);
    assert!(warm.is_warm(&address));
    assert!(warm.is_storage_warm(&address, &U256::ONE));
    assert!(!warm.is_storage_warm(&address, &U256::ZERO));
    warm.clear();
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
fn block_access_list_sorts_addresses_and_keeps_chronological_writes() {
    let mut bal = Bal::new();
    let (high, low) = (Address::repeat_byte(0xee), Address::repeat_byte(0x11));
    for (index, address) in [(1, high), (2, low), (3, high)] {
        let mut pending = PendingState::default();
        let info = AccountInfo::default().with_balance(U256::from(index));
        pending.insert_account(address, None, Some(info));
        pending.insert_storage(address, U256::ONE, U256::ZERO, U256::from(index + 10));
        bal.commit(BlockAccessIndex(index), pending);
    }
    let alloy = bal.to_alloy_bal();
    assert_eq!(
        alloy.iter().map(|a| a.address()).collect::<Vec<_>>(),
        [low, high]
    );
    let decoded = Bal::try_from(alloy).unwrap();
    assert_eq!(decoded, bal);
    for (address, index, balance) in [(high, 2, 1), (high, 4, 3), (low, 4, 2)] {
        let account = &decoded.accounts[&address];
        let mut info = AccountInfo::default();
        let after = BlockAccessIndex(index);
        assert!(account.populate_account_info(after, &mut info));
        assert_eq!(info.balance, U256::from(balance));
        assert_eq!(
            account.storage.get(&address, U256::ONE, after).unwrap(),
            Some(U256::from(balance + 10))
        );
    }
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
