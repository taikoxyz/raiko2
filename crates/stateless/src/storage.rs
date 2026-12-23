//! Batch authenticated storage reads through the existing sparse witness implementation.

use crate::sparse::SparseState;
use alloy_primitives::{Address, B256, U256, keccak256};
use raiko2_primitives::{ExecutionWitness, StatelessValidationError, WitnessStateNode};

/// Reusable trie keys for a fixed prefix of storage reads on one account.
/// Only key hashes survive across calls. Each nonempty batch authenticates its account and values.
/// An empty batch still hydrates the witness but does not look up the account.
pub struct StorageReadPlan {
    hashed_address: B256,
    hashed_slots: Vec<B256>,
}

impl StorageReadPlan {
    /// Prepare an account and raw, big-endian EVM slot numbers in result order.
    pub fn new(address: Address, slots: impl IntoIterator<Item = B256>) -> Self {
        Self {
            hashed_address: keccak256(address),
            hashed_slots: slots.into_iter().map(keccak256).collect(),
        }
    }

    /// Read the fixed slots followed by this block's additional raw slots, preserving duplicates.
    /// The caller supplies the authenticated header root independently of witness metadata.
    ///
    /// # Errors
    /// Fails on invalid witness resources or any unresolved account or storage path.
    pub fn read(
        &self,
        state_root: B256,
        additional_slots: impl IntoIterator<Item = B256>,
        witness: &ExecutionWitness,
        shared_state_nodes: &[WitnessStateNode],
    ) -> Result<Vec<U256>, StatelessValidationError> {
        let mut trie = SparseState::hydrate(witness, shared_state_nodes, state_root)?;
        let slots = self
            .hashed_slots
            .iter()
            .copied()
            .chain(additional_slots.into_iter().map(keccak256));
        trie.storage_batch_from_witness(self.hashed_address, slots)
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
    fn prepared_reads_reauthenticate_each_root_and_preserve_slot_order() {
        let address = Address::with_last_byte(1);
        let slot = B256::with_last_byte(0xa7);
        let reads = StorageReadPlan::new(address, [B256::ZERO, slot]);
        for value in [U256::from(9), U256::from(10)] {
            let (state, storage) = single_slot_tries(address, U256::from(0xa7), value);
            let root = state.hash_slow();
            let mut inline = ExecutionWitness {
                state: state
                    .rlp_nodes()
                    .into_iter()
                    .chain(storage.rlp_nodes())
                    .map(WitnessStateNode::from_bytes)
                    .collect(),
                ..Default::default()
            };
            let shared = ExecutionWitness {
                state_indices: vec![0, 1],
                ..Default::default()
            };
            assert_eq!(
                reads.read(root, [slot, B256::ZERO], &inline, &[]).unwrap(),
                [U256::ZERO, value, value, U256::ZERO]
            );
            assert_eq!(
                reads.read(root, [], &shared, &inline.state).unwrap(),
                [U256::ZERO, value]
            );
            assert!(
                reads
                    .read(B256::repeat_byte(0xff), [], &inline, &[])
                    .is_err()
            );
            inline.state.pop();
            assert!(reads.read(root, [], &inline, &[]).is_err());
        }
    }

    #[test]
    fn prepared_empty_batch_still_checks_witness_indices() {
        let reads = StorageReadPlan::new(Address::ZERO, []);
        let witness = ExecutionWitness {
            state_indices: vec![0],
            ..Default::default()
        };
        assert!(matches!(
            reads.read(EMPTY_ROOT_HASH, [], &witness, &[]),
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
