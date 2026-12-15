//! Run with each guest manifest so Cargo resolves the guest's actual collection patches.
use alloy_primitives::{b256, map::B256Map, Address, Bytes, B256, U256};
use reth_trie_common::{HashedPostState, HashedStorage};
use revm::{
    context::journal::warm_addresses::WarmAddresses,
    database::states::{
        BundleState, CacheState, PlainAccount, StorageWithOriginalValues, TransitionState,
    },
    primitives::{IndexMap, OrderedIndexMap},
    state::{
        bal::{AccountBal, Bal, BlockAccessIndex},
        Account, AccountId, AccountInfo, EvmState, EvmStorage, EvmStorageSlot, TransientStorage,
    },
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
fn block_access_list_ids_follow_first_touch_in_an_ordered_index() {
    let mut bal = Bal::new();
    let _: &OrderedIndexMap<Address, AccountBal> = &bal.accounts;

    let (high, low) = (Address::repeat_byte(0xee), Address::repeat_byte(0x11));
    for (index, address) in [(1, high), (2, low), (3, high)] {
        let mut account = Account::from(AccountInfo::default());
        account.mark_touch();
        account.info.balance = U256::from(index);
        account.storage.insert(
            U256::ONE,
            EvmStorageSlot::new_changed(U256::ZERO, U256::from(index + 10), Default::default()),
        );
        bal.update_account(BlockAccessIndex(index), address, &account);
    }
    let ids = |bal: &Bal| bal.accounts.iter().map(|(a, _)| *a).collect::<Vec<_>>();
    assert_eq!(ids(&bal), [high, low]);
    assert_eq!(bal.accounts.get_index(1).map(|(a, _)| *a), Some(low));

    let decoded: Bal = serde_json::from_slice(&serde_json::to_vec(&bal).unwrap()).unwrap();
    assert_eq!(ids(&decoded), [high, low]);

    for (address, position, balance) in [(high, 0, 3), (low, 1, 2)] {
        assert_eq!(decoded.accounts.get_full(&address).unwrap().0, position);
        let id = AccountId::new(position).unwrap();
        let after = BlockAccessIndex(4);
        let mut info = AccountInfo::default();
        decoded.populate_account_info(id, after, &mut info).unwrap();
        assert_eq!(info.balance, U256::from(balance));
        assert_eq!(
            decoded.account_storage(id, U256::ONE, after).unwrap(),
            U256::from(balance + 10)
        );
    }

    let alloy = bal.into_alloy_bal();
    assert_eq!(
        alloy.iter().map(|a| a.address).collect::<Vec<_>>(),
        [low, high]
    );
    assert_eq!(
        Bal::clone_from_alloy(&alloy).unwrap().into_alloy_bal(),
        alloy
    );
}

#[test]
fn new_keys_cost_one_tree_search() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    static COMPARISONS: AtomicUsize = AtomicUsize::new(0);
    #[derive(Clone, PartialEq, Eq)]
    struct Key(u32);

    impl Ord for Key {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            COMPARISONS.fetch_add(1, Relaxed);
            self.0.cmp(&other.0)
        }
    }

    impl PartialOrd for Key {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    // Compare with the same insertion order so the test is independent of tree height.
    let mut reference = BTreeMap::new();
    let mut map = OrderedIndexMap::<Key, u32>::new();
    for i in 0..256 {
        reference.entry(Key(i)).or_insert(i);
        let one_search = COMPARISONS.swap(0, Relaxed);
        if i % 2 == 0 {
            map.insert(Key(i), i);
        } else {
            *map.entry(Key(i)).or_default() = i;
        }
        assert_eq!(COMPARISONS.swap(0, Relaxed), one_search);
    }
}

#[test]
fn ordered_index_map_matches_indexmap() {
    let mut ordered = OrderedIndexMap::<Address, u64>::new();
    let mut reference = IndexMap::<Address, u64>::default();
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for step in 0..4096 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let key = Address::repeat_byte((seed >> 56) as u8);
        if seed & 1 == 0 {
            assert_eq!(ordered.insert(key, step), reference.insert(key, step));
        } else {
            *ordered.entry(key).or_default() += step;
            *reference.entry(key).or_default() += step;
        }
        assert_eq!(ordered.get_full(&key), reference.get_full(&key));
    }
    assert_eq!(ordered.len(), reference.len());
    assert!(ordered.iter().eq(reference.iter()));

    let json = serde_json::to_string(&ordered).unwrap();
    assert_eq!(json, serde_json::to_string(&reference).unwrap());
    let decoded: OrderedIndexMap<Address, u64> = serde_json::from_str(&json).unwrap();
    assert!(decoded.iter().eq(ordered.iter()));

    let reversed: OrderedIndexMap<_, _> = ordered.iter().rev().map(|(k, v)| (*k, *v)).collect();
    assert_eq!(reversed, ordered);
    assert!(ordered.into_iter().eq(reference));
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
