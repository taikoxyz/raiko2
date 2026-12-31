//! Batch authenticated storage reads through the existing sparse witness implementation.

use crate::sparse::{RepeatedReads, SparseState};
use alloy_primitives::{Address, B256, U256, keccak256};
use raiko2_primitives::{ExecutionWitness, StatelessValidationError, WitnessStateNode};
use std::cell::Cell;

/// The state of consecutive blocks.
///
/// One pool holds the nodes of all their roots. Each node is found by its hash, so a read only
/// trusts the root it starts from.
#[derive(Debug)]
pub struct RangeState {
    pub(crate) trie: SparseState,
    /// The lowest block number whose hash a block read.
    pub(crate) oldest_block_hash: Cell<u64>,
}

impl RangeState {
    /// `state_root` is the authenticated root before the first block. The pool consists of
    /// `shared_state_nodes` and the inline nodes of `witnesses`.
    ///
    /// # Errors
    /// Fails if a witness refers to a node outside the pool.
    pub fn new<'a>(
        state_root: B256,
        witnesses: impl IntoIterator<Item = &'a ExecutionWitness>,
        shared_state_nodes: &[WitnessStateNode],
    ) -> Result<Self, StatelessValidationError> {
        Ok(Self {
            trie: SparseState::from_pool(state_root, witnesses, shared_state_nodes)?,
            oldest_block_hash: Cell::new(u64::MAX),
        })
    }

    /// The lowest block number whose hash the blocks so far read, or `u64::MAX`.
    #[must_use]
    pub const fn oldest_block_hash(&self) -> u64 {
        self.oldest_block_hash.get()
    }

    /// The pool nodes that the reads and blocks so far needed, in hash order. The others were not
    /// read, or an earlier block computed them.
    #[must_use]
    pub fn required_nodes(&self) -> Vec<WitnessStateNode> {
        self.trie.materialized_witness_state_nodes()
    }

    /// Declare that nothing reads the state after the next block, so its new nodes are not kept. A
    /// read that does so fails.
    pub fn expect_last_block(&mut self) {
        self.trie.expect_last_transition();
    }

    /// Read `slots` of one account below `state_root`, which the caller takes from an authenticated
    /// header and never from witness metadata.
    ///
    /// # Errors
    /// Fails if the pool cannot prove the account or a slot.
    pub fn read_storage<const N: usize>(
        &mut self,
        state_root: B256,
        address: Address,
        slots: [B256; N],
    ) -> Result<[U256; N], StatelessValidationError> {
        let root = self.trie.storage_root_at(state_root, keccak256(address))?;
        let mut values = [U256::ZERO; N];
        for (value, slot) in values.iter_mut().zip(slots) {
            *value = self.trie.storage_at(root, keccak256(slot))?;
        }
        Ok(values)
    }
}

/// Fixed slots of one account that are read after each block of a range.
///
/// A read authenticates every value against its root. It reuses the values below trie nodes that
/// the previous root shares.
#[derive(Debug)]
pub struct StorageReadPlan {
    hashed_address: B256,
    reads: RepeatedReads,
}

impl StorageReadPlan {
    /// Prepare an account and raw, big-endian EVM slot numbers in result order.
    pub fn new(address: Address, slots: impl IntoIterator<Item = B256>) -> Self {
        Self {
            hashed_address: keccak256(address),
            reads: RepeatedReads::new(slots.into_iter().map(keccak256)),
        }
    }

    /// Read the fixed slots and this block's additional raw slots, preserving duplicates. Without
    /// any slot there is nothing to prove.
    /// The caller supplies the authenticated header root independently of witness metadata.
    ///
    /// # Errors
    /// Fails on any unresolved account or storage path.
    pub fn read(
        &mut self,
        state: &mut RangeState,
        state_root: B256,
        additional_slots: &[B256],
    ) -> Result<(&[U256], Vec<U256>), StatelessValidationError> {
        if self.reads.is_empty() && additional_slots.is_empty() {
            return Ok((&[], Vec::new()));
        }
        let root = state
            .trie
            .storage_root_at(state_root, self.hashed_address)?;
        let additional = additional_slots
            .iter()
            .map(|slot| state.trie.storage_at(root, keccak256(slot)))
            .collect::<Result<_, _>>()?;
        Ok((state.trie.storage_again(root, &mut self.reads)?, additional))
    }
}

/// Reads all requested words with one sparse-state hydration and storage paths cached by node digest.
///
/// `state_root` must come from the composing verifier's authenticated full header, never cached
/// witness metadata. Missing proof nodes fail; only an authenticated absence returns zero.
/// Storage proofs use state nodes only and ignore witness bytecode.
///
/// # Errors
/// Returns an error if any requested account or slot cannot be resolved against `state_root`.
pub fn read_storage_batch_with_witness_resources(
    state_root: B256,
    requests: &[(Address, U256)],
    witness: &ExecutionWitness,
    shared_state_nodes: &[WitnessStateNode],
) -> Result<Vec<U256>, StatelessValidationError> {
    let trie = SparseState::hydrate(witness, shared_state_nodes, state_root)?;
    requests
        .iter()
        .map(|&(address, slot)| trie.storage_from_witness(address, slot))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StatelessTrie, read_parent_storage_with_witness_resources};
    use alloy_consensus::TrieAccount;
    use alloy_primitives::{Bytes, KECCAK256_EMPTY, keccak256};
    use alloy_trie::EMPTY_ROOT_HASH;
    use raiko2_primitives::WitnessHeader;
    use risc0_ethereum_trie::Trie;

    fn single_slot_tries(address: Address, slot: U256, value: U256) -> (Trie, Trie) {
        let mut storage = Trie::default();
        storage.insert(keccak256(B256::from(slot)), alloy_rlp::encode(value));
        let mut state = Trie::default();
        state.insert(
            keccak256(address),
            alloy_rlp::encode(TrieAccount {
                nonce: 1,
                balance: U256::ZERO,
                storage_root: storage.hash_slow(),
                code_hash: KECCAK256_EMPTY,
            }),
        );
        (state, storage)
    }

    #[test]
    fn prepared_reads_authenticate_each_root_and_preserve_slot_order() {
        let address = Address::with_last_byte(1);
        let slot = B256::with_last_byte(0xa7);
        let values = [U256::from(9), U256::from(10)];
        let tries = values.map(|value| single_slot_tries(address, U256::from(0xa7), value));
        let nodes = tries
            .iter()
            .flat_map(|(state, storage)| [state, storage])
            .flat_map(Trie::rlp_nodes)
            .map(WitnessStateNode::from_bytes)
            .collect::<Vec<_>>();
        let inline = ExecutionWitness {
            state: nodes.clone(),
            ..Default::default()
        };
        let shared = ExecutionWitness {
            state_indices: (0..nodes.len() as u32).collect(),
            ..Default::default()
        };
        for (witness, pool) in [(&inline, &[][..]), (&shared, &nodes)] {
            let mut state = RangeState::new(EMPTY_ROOT_HASH, [witness], pool).unwrap();
            let mut reads = StorageReadPlan::new(address, [B256::ZERO, slot]);
            for ((trie, _), value) in tries.iter().zip(values).cycle().take(5) {
                let root = trie.hash_slow();
                let (fixed, additional) =
                    reads.read(&mut state, root, &[slot, B256::ZERO]).unwrap();
                assert_eq!(fixed, [U256::ZERO, value]);
                assert_eq!(additional, [value, U256::ZERO]);
                assert_eq!(
                    state
                        .read_storage(root, address, [slot, B256::ZERO])
                        .unwrap(),
                    [value, U256::ZERO]
                );
                assert!(
                    reads
                        .read(&mut state, B256::repeat_byte(0xff), &[])
                        .is_err()
                );
            }
        }

        // The values of the first root prove nothing about the second one.
        let [first, second] = tries.map(|(state, _)| state.hash_slow());
        let partial = ExecutionWitness {
            state: nodes[..3].to_vec(),
            ..Default::default()
        };
        let mut state = RangeState::new(EMPTY_ROOT_HASH, [&partial], &[]).unwrap();
        let mut reads = StorageReadPlan::new(address, [slot]);
        assert_eq!(reads.read(&mut state, first, &[]).unwrap().0, [values[0]]);
        assert!(reads.read(&mut state, second, &[]).is_err());
        assert_eq!(reads.read(&mut state, first, &[]).unwrap().0, [values[0]]);
    }

    #[test]
    fn range_state_checks_the_indices_of_every_witness() {
        let valid = ExecutionWitness::default();
        let invalid = ExecutionWitness {
            state_indices: vec![0],
            ..Default::default()
        };
        assert!(matches!(
            RangeState::new(EMPTY_ROOT_HASH, [&valid, &invalid], &[]),
            Err(StatelessValidationError::SharedWitnessStateIndexOutOfBounds { index: 0, len: 0 })
        ));
    }

    #[test]
    fn storage_reads_skip_invalid_code_but_execution_rejects_it() {
        let address = Address::with_last_byte(1);
        let slot = U256::from(2);
        let value = U256::from(9);
        let (state, storage) = single_slot_tries(address, slot, value);
        let root = state.hash_slow();
        let nodes = [
            WitnessStateNode::from_bytes(state.rlp_nodes().pop().unwrap()),
            WitnessStateNode::from_bytes(storage.rlp_nodes().pop().unwrap()),
        ];
        let witness = ExecutionWitness {
            state_indices: vec![0, 1],
            // A truncated EIP-7702 delegation fails bytecode decoding.
            codes: vec![Bytes::from_static(&[0xef, 0x01])],
            ..Default::default()
        };
        let headers = [WitnessHeader::from_header(alloy_consensus::Header {
            state_root: root,
            ..Default::default()
        })];
        let batch = |pool: &[WitnessStateNode]| {
            read_storage_batch_with_witness_resources(root, &[(address, slot)], &witness, pool)
        };
        assert_eq!(batch(&nodes).unwrap(), vec![value]);
        assert_eq!(
            read_parent_storage_with_witness_resources(address, slot, &witness, &headers, &nodes)
                .unwrap(),
            value
        );
        assert!(matches!(
            batch(&nodes[..1]),
            Err(StatelessValidationError::SharedWitnessStateIndexOutOfBounds { index: 1, len: 1 })
        ));
        assert!(matches!(
            SparseState::new_with_state_pool(&witness, &nodes, root),
            Err(StatelessValidationError::Custom("invalid witness bytecode"))
        ));
    }

    #[test]
    fn batch_authenticates_inline_and_shared_storage_nodes() {
        let address = Address::with_last_byte(1);
        let slot = U256::from(2);
        let value = U256::from(9);
        let (state, storage) = single_slot_tries(address, slot, value);
        let (_, other) = single_slot_tries(address, slot, value + U256::ONE);
        let root = state.hash_slow();
        let account = WitnessStateNode::from_bytes(state.rlp_nodes().pop().unwrap());
        let original = WitnessStateNode::from_bytes(storage.rlp_nodes().pop().unwrap());
        let replacement = WitnessStateNode::from_bytes(other.rlp_nodes().pop().unwrap());
        assert_eq!(original.hash(), storage.hash_slow());
        assert_eq!(replacement.hash(), other.hash_slow());

        let read = |node| {
            let inline = ExecutionWitness {
                state: vec![account.clone(), node],
                ..Default::default()
            };
            let shared = ExecutionWitness {
                state_indices: vec![0, 1],
                ..Default::default()
            };
            let requests = [(address, slot)];
            [
                read_storage_batch_with_witness_resources(root, &requests, &inline, &[]),
                read_storage_batch_with_witness_resources(root, &requests, &shared, &inline.state),
            ]
        };
        for result in read(original) {
            assert_eq!(result.unwrap(), vec![value]);
        }
        for result in read(replacement) {
            result.expect_err(
                "a different storage leaf cannot authenticate against the original root",
            );
        }
    }

    #[test]
    fn batch_proves_present_and_absent_slots_ignoring_cached_metadata() {
        let address = Address::with_last_byte(1);
        let (state, storage) = single_slot_tries(address, U256::from(2), U256::from(9));
        let root = state.hash_slow();
        let witness = ExecutionWitness {
            state: state
                .rlp_nodes()
                .into_iter()
                .chain(storage.rlp_nodes())
                .map(WitnessStateNode::from_bytes)
                .collect(),
            headers: vec![WitnessHeader::from_header(alloy_consensus::Header {
                state_root: B256::repeat_byte(0xff),
                ..Default::default()
            })],
            ..Default::default()
        };
        assert_eq!(
            read_storage_batch_with_witness_resources(
                root,
                &[(address, U256::from(2)), (address, U256::from(3))],
                &witness,
                &[]
            )
            .unwrap(),
            vec![U256::from(9), U256::ZERO]
        );
        let absent = read_storage_batch_with_witness_resources(
            EMPTY_ROOT_HASH,
            &[(address, U256::from(2))],
            &ExecutionWitness::default(),
            &[],
        )
        .unwrap();
        assert_eq!(absent, vec![U256::ZERO]);
        let incomplete = ExecutionWitness {
            state: state
                .rlp_nodes()
                .into_iter()
                .map(WitnessStateNode::from_bytes)
                .collect(),
            ..Default::default()
        };
        assert!(
            read_storage_batch_with_witness_resources(
                root,
                &[(address, U256::from(2))],
                &incomplete,
                &[]
            )
            .is_err()
        );
        assert!(
            read_storage_batch_with_witness_resources(
                B256::repeat_byte(0xff),
                &[(address, U256::from(2))],
                &witness,
                &[]
            )
            .is_err()
        );
    }
}
