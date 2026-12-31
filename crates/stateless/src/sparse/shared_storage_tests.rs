use super::{RlpTrie, SparseState, TriePaths, TrieUpdate, leaf_item};
use crate::trie::StatelessTrie;
use alloy_consensus::TrieAccount;
use alloy_primitives::{Address, B256, Bytes, U256, keccak256, map::B256Map};
use raiko2_primitives::{ExecutionWitness, WitnessStateNode};
use reth_primitives_traits::Account;
use reth_trie_common::{HashedPostState, HashedStorage};
use std::collections::BTreeMap;

fn key(slot: u64) -> B256 {
    keccak256(B256::from(U256::from(slot)))
}

fn fixture(count: u64, slots: u64) -> (SparseState, RlpTrie<U256>, Vec<Address>) {
    let mut storage = RlpTrie::default();
    for i in 0..slots {
        storage.insert(key(i), U256::from(i + 1));
    }
    let storage_root = storage.inner.hash();
    let addresses = (1..=count)
        .map(|i| Address::from_word(B256::from(U256::from(i))))
        .collect::<Vec<_>>();
    let mut accounts = RlpTrie::default();
    for address in &addresses {
        accounts.insert(
            keccak256(address),
            TrieAccount {
                storage_root,
                ..Default::default()
            },
        );
    }
    let witness = ExecutionWitness {
        state: accounts
            .rlp_nodes()
            .into_iter()
            .chain(storage.rlp_nodes())
            .map(WitnessStateNode::from_bytes)
            .collect(),
        ..Default::default()
    };
    let (sparse, _) = SparseState::new(&witness, accounts.inner.hash()).unwrap();
    (sparse, storage, addresses)
}

#[test]
fn account_only_access_never_opens_storage() {
    let (mut sparse, _, accounts) = fixture(16, 8);
    for &address in &accounts {
        assert!(sparse.account(address).unwrap().is_some());
    }
    assert_eq!(sparse.storage_trie_count(), 0);
    let changes = HashedPostState::default().with_accounts(accounts.iter().map(|a| {
        (
            keccak256(a),
            Some(Account {
                nonce: 2,
                ..Default::default()
            }),
        )
    }));
    sparse.calculate_state_root(changes).unwrap();
    assert_eq!(sparse.storage_trie_count(), 0);
    assert_eq!(sparse.storage(accounts[0], U256::ZERO).unwrap(), U256::ONE);
}

#[test]
fn identical_roots_share_visited_paths() {
    for count in [1, 8, 64, 128] {
        let (sparse, storage, accounts) = fixture(count, 64);
        for address in accounts {
            for slot in [0, 23, 63] {
                assert_eq!(
                    sparse.storage(address, U256::from(slot)).unwrap(),
                    U256::from(slot + 1)
                );
            }
        }
        assert_eq!(sparse.storage_trie_count(), 1);
        assert!(sparse.storage_node_count() < storage.size());
        #[cfg(feature = "mpt-metrics")]
        assert_eq!(
            sparse
                .mpt_workload_metrics()
                .storage_materializations
                .operations,
            1
        );
    }
}

#[test]
fn consecutive_storage_reads_follow_account_updates_and_deletion() {
    let (mut sparse, _, addresses) = fixture(2, 2);
    let address = addresses[0];
    let hash = keccak256(address);
    assert_eq!(sparse.storage(address, U256::ZERO).unwrap(), U256::ONE);

    let value = U256::from(99);
    let post = HashedPostState::default()
        .with_accounts([(hash, Some(Account::default()))])
        .with_storages([(hash, HashedStorage::from_iter([(key(0), value)]))]);
    sparse.calculate_state_root(post.clone()).unwrap();
    assert_eq!(sparse.storage(address, U256::ZERO).unwrap(), value);
    // These addresses differ only in the last byte and originally shared a storage root.
    assert_eq!(sparse.storage(addresses[1], U256::ZERO).unwrap(), U256::ONE);
    assert_eq!(sparse.storage(address, U256::ZERO).unwrap(), value);

    let deletion = HashedPostState::default().with_accounts([(hash, None)]);
    sparse.calculate_state_root(deletion).unwrap();
    #[cfg(feature = "mpt-metrics")]
    let before = sparse.mpt_workload_metrics();
    assert_eq!(sparse.storage(address, U256::ZERO).unwrap(), U256::ZERO);
    assert_eq!(sparse.storage(address, U256::ONE).unwrap(), U256::ZERO);
    #[cfg(feature = "mpt-metrics")]
    {
        // The second slot reuses the proven absence of this account.
        let after = sparse.mpt_workload_metrics();
        assert_eq!(
            after.account_reads.operations - before.account_reads.operations,
            1
        );
        assert_eq!(
            after.storage_reads.operations - before.storage_reads.operations,
            2
        );
    }

    sparse.calculate_state_root(post).unwrap();
    assert_eq!(sparse.storage(address, U256::ZERO).unwrap(), value);
    assert_eq!(sparse.storage(address, U256::ONE).unwrap(), U256::ZERO);
    assert_eq!(
        sparse.storage(addresses[1], U256::ONE).unwrap(),
        U256::from(2)
    );
}

#[test]
fn independent_writers_match_full_tries_and_preserve_unchanged_slots() {
    let (mut sparse, original, mut accounts) = fixture(5, 32);
    accounts.sort_by_key(|a| keccak256(a));
    let mut expected = RlpTrie::default();
    let mut post = HashedPostState::default();
    for (i, &address) in accounts.iter().enumerate() {
        assert_eq!(sparse.storage(address, U256::ZERO).unwrap(), U256::ONE);
        let hash = keccak256(address);
        if i == 4 {
            post.accounts.insert(hash, None);
            continue;
        }
        let mut reference = original.clone();
        if i < 3 {
            post.accounts.insert(hash, Some(Account::default()));
            let value = U256::from(i + 100);
            let slot = key(33 + i as u64);
            let mut slots = vec![(slot, value), (key(0), value)];
            reference.insert(slot, value);
            reference.insert(key(0), value);
            if i == 2 {
                // Leave a single old leaf in addition to the new one.
                for j in 1..32 {
                    reference.inner.remove(key(j));
                    slots.push((key(j), U256::ZERO));
                }
            }
            post.storages.insert(hash, HashedStorage::from_iter(slots));
        }
        expected.insert(
            hash,
            TrieAccount {
                storage_root: reference.inner.hash(),
                ..Default::default()
            },
        );
    }
    assert_eq!(
        sparse.calculate_state_root(post).unwrap(),
        expected.inner.hash()
    );
    for (address, value) in accounts.iter().zip([100, 101, 102, 1, 0]) {
        assert_eq!(
            sparse.storage(*address, U256::ZERO).unwrap(),
            U256::from(value)
        );
    }
    assert_eq!(
        sparse.storage(accounts[1], U256::from(25)).unwrap(),
        U256::from(26)
    );
    assert_eq!(
        sparse.storage(accounts[2], U256::from(25)).unwrap(),
        U256::ZERO
    );
    assert!(sparse.account(accounts[4]).unwrap().is_none());
}

#[test]
fn a_writer_needs_only_the_nodes_it_opens() {
    let (sparse, mut storage, _) = fixture(2, 96);
    let root = storage.inner.hash();
    let writes = [
        (key(8), Some(leaf_item(U256::from(99)))),
        (key(64), None),
        (key(500), Some(leaf_item(U256::from(7)))),
    ]
    .into_iter()
    .collect::<BTreeMap<_, _>>()
    .into_iter()
    .collect::<Vec<_>>();
    let apply = |source: &B256Map<Bytes>| {
        let mut paths = TriePaths::default();
        let mut created = Vec::new();
        let update = TrieUpdate {
            paths: &mut paths,
            source,
            created: &mut created,
        };
        update.apply(root, &writes).map(|root| (root, paths.nodes))
    };

    let mut source = sparse.nodes.borrow().by_digest.clone();
    let (updated, opened) = apply(&source).unwrap();
    assert!(opened.len() < storage.size());
    storage.insert(key(8), U256::from(99));
    storage.insert(key(500), U256::from(7));
    storage.inner.remove(key(64));
    assert_eq!(updated, storage.inner.hash());

    source.retain(|hash, _| opened.contains(hash));
    assert_eq!(apply(&source).unwrap(), (updated, opened.clone()));
    for hash in opened {
        let mut missing = source.clone();
        missing.remove(&hash);
        assert!(apply(&missing).is_err());
    }
}

#[test]
fn computed_roots_can_be_shared_across_successive_transitions() {
    let (mut sparse, _, addresses) = fixture(3, 0);
    for (round, values) in [[7, 7, 7], [8, 9, 7], [7, 10, 10], [11, 12, 13]]
        .into_iter()
        .enumerate()
    {
        let mut post = HashedPostState::default();
        let mut expected = RlpTrie::default();
        for (i, &address) in addresses.iter().enumerate() {
            let hash = keccak256(address);
            let value = U256::from(values[i]);
            if round != 1 || i != 2 {
                post.accounts.insert(hash, Some(Account::default()));
                post.storages
                    .insert(hash, HashedStorage::from_iter([(key(1), value)]));
            }
            let mut storage = RlpTrie::default();
            storage.insert(key(1), value);
            expected.insert(
                hash,
                TrieAccount {
                    storage_root: storage.inner.hash(),
                    ..Default::default()
                },
            );
        }
        assert_eq!(
            sparse.calculate_state_root(post).unwrap(),
            expected.inner.hash()
        );
        for (i, &address) in addresses.iter().enumerate() {
            assert_eq!(
                sparse.storage(address, U256::ONE).unwrap(),
                U256::from(values[i])
            );
        }
    }
}

#[test]
fn writer_order_and_cache_warmth_do_not_change_the_state_root() {
    use alloy_trie::root::{state_root_unhashed, storage_root_unsorted};

    for n in [1_u64, 2, 8, 32, 96] {
        let (sparse, _, accounts) = fixture(8, n);
        let mut post = HashedPostState::default();
        let mut expected = Vec::new();
        for (i, &address) in accounts.iter().enumerate() {
            let hash = keccak256(address);
            let mut leaves = (0..n)
                .map(|j| (key(j), U256::from(j + 1)))
                .collect::<BTreeMap<_, _>>();
            let mut slots = Vec::new();
            for j in 0..=n {
                let value = match (j + i as u64) % 5 {
                    0 => U256::ZERO,
                    1 => U256::from(1000 + j),
                    _ => continue,
                };
                if value.is_zero() {
                    leaves.remove(&key(j));
                } else {
                    leaves.insert(key(j), value);
                }
                slots.push((key(j), value));
            }
            post.accounts.insert(hash, Some(Account::default()));
            post.storages.insert(hash, HashedStorage::from_iter(slots));
            expected.push((
                address,
                TrieAccount {
                    storage_root: storage_root_unsorted(leaves),
                    ..Default::default()
                },
            ));
        }
        let root = state_root_unhashed(expected);
        let mut warm = sparse.clone();
        for &address in accounts.iter().rev() {
            assert_eq!(warm.storage(address, U256::ZERO).unwrap(), U256::ONE);
        }
        let mut cold = sparse;
        let mut reverse = HashedPostState::default();
        for address in accounts.iter().rev() {
            let hash = keccak256(address);
            reverse.accounts.insert(hash, post.accounts[&hash]);
            reverse.storages.insert(hash, post.storages[&hash].clone());
        }
        assert_eq!(warm.calculate_state_root(post).unwrap(), root);
        assert_eq!(cold.calculate_state_root(reverse).unwrap(), root);
    }
}

/// Different roots redirect only one branch. All other branches are identical.
fn overlapping() -> (SparseState, Vec<Address>, Vec<RlpTrie<U256>>) {
    let (_, storage, addresses) = fixture(8, 96);
    assert_ne!(key(0)[0] >> 4, key(1)[0] >> 4);
    let mut accounts = RlpTrie::default();
    let mut nodes = Vec::new();
    let mut tries = Vec::new();
    for (index, address) in addresses.iter().enumerate() {
        let mut trie = storage.clone();
        trie.insert(key(1), U256::from(index + 100));
        accounts.insert(
            keccak256(address),
            TrieAccount {
                storage_root: trie.inner.hash(),
                ..Default::default()
            },
        );
        nodes.extend(trie.rlp_nodes());
        tries.push(trie);
    }
    nodes.extend(accounts.rlp_nodes());
    let witness = ExecutionWitness {
        state: ExecutionWitness::canonicalize_state_nodes(
            nodes
                .into_iter()
                .map(WitnessStateNode::from_bytes)
                .collect(),
        ),
        ..Default::default()
    };
    let (sparse, _) = SparseState::new(&witness, accounts.inner.hash()).unwrap();
    (sparse, addresses, tries)
}

#[test]
fn different_roots_reuse_only_the_visited_storage_nodes() {
    let (sparse, addresses, tries) = overlapping();
    assert_eq!(sparse.storage(addresses[0], U256::ZERO).unwrap(), U256::ONE);
    let first = sparse.storage_node_count();
    assert!(first < tries[0].size());
    for (i, &address) in addresses.iter().enumerate() {
        assert_eq!(sparse.storage(address, U256::ZERO).unwrap(), U256::ONE);
        assert_eq!(sparse.storage_node_count(), first + i);
    }
    #[cfg(feature = "mpt-metrics")]
    assert_eq!(
        sparse
            .mpt_workload_metrics()
            .storage_materializations
            .resolved_hashed_rlp_nodes,
        sparse.storage_node_count() as u64
    );
    for (i, &address) in addresses.iter().enumerate() {
        assert_eq!(
            sparse.storage(address, U256::ONE).unwrap(),
            U256::from(i + 100)
        );
        assert_eq!(
            sparse.storage(address, U256::from(888)).unwrap(),
            U256::ZERO
        );
    }
}

#[test]
fn first_writers_of_overlapping_roots_only_open_update_paths() {
    let (mut sparse, addresses, mut tries) = overlapping();
    let mut post = HashedPostState::default();
    let mut expected = RlpTrie::default();
    for (i, (&address, trie)) in addresses.iter().zip(&mut tries).enumerate() {
        let hash = keccak256(address);
        let value = U256::from(i + 200);
        post.accounts.insert(hash, Some(Account::default()));
        post.storages
            .insert(hash, HashedStorage::from_iter([(key(0), value)]));
        trie.insert(key(0), value);
        expected.insert(
            hash,
            TrieAccount {
                storage_root: trie.inner.hash(),
                ..Default::default()
            },
        );
    }
    assert_eq!(
        sparse.calculate_state_root(post).unwrap(),
        expected.inner.hash()
    );
    assert!(sparse.storage_node_count() < tries[0].size());
    #[cfg(feature = "mpt-metrics")]
    assert!(
        sparse
            .mpt_workload_metrics()
            .storage_materializations
            .resolved_hashed_rlp_nodes
            < (tries[0].size() * addresses.len()) as u64
    );
    for (i, &address) in addresses.iter().enumerate() {
        for (slot, value) in [(0, 200 + i), (1, 100 + i), (83, 84)] {
            assert_eq!(
                sparse.storage(address, U256::from(slot)).unwrap(),
                U256::from(value)
            );
        }
    }
}

#[test]
fn partial_witness_distinguishes_absence_from_a_missing_path() {
    let (full, addresses, _) = overlapping();
    let address = addresses[0];
    assert_eq!(full.storage(address, U256::ZERO).unwrap(), U256::ONE);
    let root = full.state_root;
    // Reopen just the exported read paths. The other branch is still a
    // commitment, so it cannot be treated as proof of a zero value.
    let witness = ExecutionWitness {
        state: full.materialized_witness_state_nodes(),
        ..Default::default()
    };
    let (mut partial, _) = SparseState::new(&witness, root).unwrap();
    assert_eq!(partial.storage(address, U256::ZERO).unwrap(), U256::ONE);
    assert!(
        partial
            .storage_batch_from_witness(keccak256(address), [key(0), key(1)].into_iter())
            .is_err()
    );
    assert!(partial.storage(address, U256::ONE).is_err());
    // Slot zero is proven for the first account only, even on a retry.
    for _ in 0..2 {
        assert!(partial.storage(addresses[1], U256::ZERO).is_err());
    }
    assert_eq!(partial.storage(address, U256::ZERO).unwrap(), U256::ONE);
    let hash = keccak256(address);
    let post = HashedPostState::default()
        .with_accounts([(hash, Some(Account::default()))])
        .with_storages([(hash, HashedStorage::from_iter([(key(1), U256::ONE)]))]);
    assert!(partial.calculate_state_root(post).is_err());
    assert_eq!(full.storage(address, U256::ONE).unwrap(), U256::from(100));
}

#[test]
fn inline_branch_and_leaves_match_full_trie_before_and_after_collapse() {
    use alloy_trie::EMPTY_ROOT_HASH;
    let mut paths = TriePaths::default();
    let mut full = RlpTrie::default();
    let a = B256::ZERO;
    let b = B256::with_last_byte(1);
    full.insert(a, U256::ONE);
    full.insert(b, U256::from(2));
    let root = full.inner.hash();
    let source = full
        .rlp_nodes()
        .into_iter()
        .map(|node| (keccak256(&node), node))
        .collect();
    assert_eq!(
        paths
            .read_batch(root, [b, a, b, B256::repeat_byte(1)].into_iter(), &source)
            .unwrap(),
        [U256::from(2), U256::ONE, U256::from(2), U256::ZERO]
    );
    for slot in [a, b, B256::with_last_byte(2), B256::repeat_byte(1)] {
        assert_eq!(
            paths.read::<U256>(root, slot, &source).unwrap(),
            full.get(slot).unwrap()
        );
    }
    assert_eq!(paths.nodes.len(), 1);
    assert_eq!(
        paths.read::<U256>(EMPTY_ROOT_HASH, a, &source).unwrap(),
        None
    );
}

/// Two keys that split at each nibble give every compact path length, odd and even.
#[test]
fn reads_match_a_full_trie_wherever_the_keys_diverge() {
    let with_nibble = |mut key: B256, i: usize, value: u8| {
        key[i / 2] |= value << (4 * (1 - i % 2));
        key
    };
    for split in 0..64 {
        let keys = [B256::ZERO, with_nibble(B256::ZERO, split, 1)];
        let mut full = RlpTrie::default();
        for (key, value) in keys.into_iter().zip([1, 1000]) {
            full.insert(key, U256::from(value));
        }
        let source = full
            .rlp_nodes()
            .into_iter()
            .map(|node| (keccak256(&node), node))
            .collect();
        let probes = keys
            .into_iter()
            .chain((0..128).map(|i| with_nibble(keys[i / 64], i % 64, 2)));
        let batch = TriePaths::default()
            .read_batch(full.inner.hash(), probes.clone(), &source)
            .unwrap();
        for (probe, batched) in probes.zip(batch) {
            let expected = full.get(probe).unwrap();
            assert_eq!(
                TriePaths::default()
                    .read::<U256>(full.inner.hash(), probe, &source)
                    .unwrap(),
                expected,
                "split {split}, key {probe}"
            );
            assert_eq!(
                batched,
                expected.unwrap_or_default(),
                "split {split}, key {probe}"
            );
        }
    }
}

#[test]
fn writes_can_follow_a_transition_without_intervening_reads() {
    let (mut sparse, mut storage, addresses) = fixture(1, 32);
    let address = addresses[0];
    let hash = keccak256(address);
    for (slot, value) in [(1, 99), (1, 0), (23, 101), (42, 102)] {
        let update = HashedStorage::from_iter([(key(slot), U256::from(value))]);
        let post = HashedPostState::default()
            .with_accounts([(hash, Some(Account::default()))])
            .with_storages([(hash, update)]);
        if value == 0 {
            storage.inner.remove(key(slot));
        } else {
            storage.insert(key(slot), U256::from(value));
        }
        let mut expected = RlpTrie::default();
        expected.insert(
            hash,
            TrieAccount {
                storage_root: storage.inner.hash(),
                ..Default::default()
            },
        );
        assert_eq!(
            sparse.calculate_state_root(post).unwrap(),
            expected.inner.hash()
        );
    }
    for (slot, expected) in [(0, 1), (1, 0), (23, 101), (42, 102)] {
        assert_eq!(
            sparse.storage(address, U256::from(slot)).unwrap(),
            U256::from(expected)
        );
    }
}

/// Reads must expand only the requested account paths, and every transition must give the root
/// of a full trie.
#[test]
fn account_paths_match_a_full_trie_across_random_transitions() {
    let address = |i: u64| Address::from_word(B256::from(U256::from(i + 1)));
    for count in [1u64, 2, 17, 300] {
        let (mut sparse, _, _) = fixture(count, 0);
        let storage_root = RlpTrie::<U256>::default().inner.hash();
        let mut full = RlpTrie::default();
        for i in 0..count {
            let account = TrieAccount {
                storage_root,
                ..Default::default()
            };
            full.insert(keccak256(address(i)), account);
        }
        assert_eq!(sparse.state_node_count(), 0);
        assert!(sparse.account(address(0)).unwrap().is_some());
        assert!(count < 17 || sparse.state_node_count() < full.size() / 4);

        let mut seed = count;
        let mut random = || {
            seed = u64::from_be_bytes(keccak256(seed.to_be_bytes())[..8].try_into().unwrap());
            seed
        };
        for round in 0..12 {
            let mut accounts = std::collections::BTreeMap::new();
            for _ in 0..random() % 24 {
                let nonce = random();
                accounts.insert(random() % (2 * count), (nonce % 3 != 0).then_some(nonce));
            }
            if round == 11 {
                // Leave one account, then none.
                accounts = (1..2 * count).map(|i| (i, None)).collect();
            }
            let mut post = HashedPostState::default();
            for (&i, &nonce) in &accounts {
                let hash = keccak256(address(i));
                let account = nonce.map(|nonce| Account {
                    nonce,
                    ..Default::default()
                });
                post.accounts.insert(hash, account);
                if let Some(nonce) = nonce {
                    full.insert(
                        hash,
                        TrieAccount {
                            nonce,
                            storage_root,
                            ..Default::default()
                        },
                    );
                } else {
                    full.inner.remove(hash);
                }
            }
            assert_eq!(
                sparse.calculate_state_root(post).unwrap(),
                full.inner.hash()
            );
            for i in 0..2 * count {
                assert_eq!(
                    sparse.account(address(i)).unwrap(),
                    full.get(keccak256(address(i))).unwrap()
                );
            }
        }
    }
}

#[test]
fn batch_shares_branches_and_preserves_mixed_reads_in_request_order() {
    let (mut sparse, _, accounts) = fixture(1, 258);
    let slots = (0..258).rev().chain([4, 258, 200, 259, 200]);
    let expected = slots
        .clone()
        .map(|i| U256::from(if i < 258 { i + 1 } else { 0 }))
        .collect::<Vec<_>>();
    #[cfg(feature = "mpt-metrics")]
    let single = sparse.clone();
    let actual = sparse
        .storage_batch_from_witness(keccak256(accounts[0]), slots.clone().map(key))
        .unwrap();
    assert_eq!(actual, expected);
    #[cfg(feature = "mpt-metrics")]
    {
        for i in slots {
            single.storage(accounts[0], U256::from(i)).unwrap();
        }
        let batch = sparse.mpt_workload_metrics().storage_reads;
        let scalar = single.mpt_workload_metrics().storage_reads;
        assert_eq!(batch.operations, scalar.operations);
        assert_eq!(batch.visited_nodes.leaf, scalar.visited_nodes.leaf);
        assert!(batch.visited_nodes.branch < scalar.visited_nodes.branch);
    }
}

#[test]
fn cached_branch_validates_the_selected_child_lazily() {
    use alloy_trie::{
        TrieMask,
        nodes::{BranchNode, RlpNode},
    };
    // This inline leaf is 32 bytes long. It cannot be embedded even when
    // its key differs from the requested slot.
    let mut leaf = [1u8; 32];
    leaf[..3].copy_from_slice(&[0xdf, 0x20, 0x9d]);
    let missing = RlpNode::word_rlp(&B256::repeat_byte(7));
    let branch = |child| {
        alloy_rlp::encode(BranchNode::new(
            vec![child, missing.clone()],
            TrieMask::new(3),
        ))
    };
    let inner = branch(RlpNode::from_raw(&leaf).unwrap());
    let root = branch(RlpNode::word_rlp(&keccak256(&inner)));
    let hash = keccak256(&root);
    let source = [inner, root]
        .into_iter()
        .map(|node| (keccak256(&node), node.into()))
        .collect();
    // 02 opens both branches but no child of the second one. 00 and 01 then
    // select the oversized inline leaf and the missing digest respectively.
    let absent = B256::repeat_byte(0x02);
    let mut paths = TriePaths::default();
    assert_eq!(
        paths
            .read_batch(hash, [absent, absent].into_iter(), &source)
            .unwrap(),
        [U256::ZERO; 2]
    );
    for slot in [B256::ZERO, B256::repeat_byte(0x01)] {
        let err = paths.read::<U256>(hash, slot, &source).unwrap_err();
        assert_eq!(
            paths
                .read_batch(hash, [absent, slot].into_iter(), &source)
                .unwrap_err(),
            (slot, err)
        );
    }
}
