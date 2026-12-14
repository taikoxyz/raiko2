use super::{RlpTrie, SparseState, write_paths};
use crate::trie::StatelessTrie;
use alloy_consensus::TrieAccount;
use alloy_primitives::{Address, B256, U256, keccak256};
use raiko2_primitives::{ExecutionWitness, WitnessStateNode};
use reth_primitives_traits::Account;
use reth_trie_common::{HashedPostState, HashedStorage};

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
fn storage_is_materialized_once_per_distinct_root() {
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
        assert_eq!(sparse.storage_node_count(), storage.size());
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
fn shared_writer_only_reveals_required_paths_and_deletion_siblings() {
    let (sparse, mut storage, _) = fixture(2, 96);
    let root = storage.inner.hash();
    let updates = [(key(8), U256::from(99)), (key(64), U256::ZERO)];
    let proof = write_paths::collect(root, &updates, &sparse.rlp_by_digest).unwrap();
    assert!(proof.len() < storage.size());
    let mut view = RlpTrie::<U256>::from_prehashed(root, &proof).unwrap();
    for t in [&mut view, &mut storage] {
        t.inner.insert(key(8), alloy_rlp::encode(U256::from(99)));
        t.inner.remove(key(64));
    }
    assert_eq!(view.inner.hash(), storage.inner.hash());
    let mut missing = proof;
    missing.remove(&root);
    assert!(write_paths::collect(root, &updates, &missing).is_err());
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
    use std::collections::BTreeMap;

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
