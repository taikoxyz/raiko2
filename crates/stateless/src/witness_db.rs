//! Stateless execution over a witness-backed [`Database`].

use crate::trie::StatelessTrie;
use alloy_primitives::{Address, B256, U256};
use evm2::{AccountInfo, bytecode::Bytecode, evm::Database};
use reth_errors::ProviderError;
use std::{borrow::Cow, cell::Cell, collections::BTreeMap, format};

#[derive(Debug, Clone, Default)]
pub(super) struct AncestorHashes<'a> {
    start_block_number: u64,
    hashes: Cow<'a, [B256]>,
    oldest_read: Option<&'a Cell<u64>>,
}

impl<'a> AncestorHashes<'a> {
    pub(super) fn new(start_block_number: u64, hashes: impl Into<Cow<'a, [B256]>>) -> Self {
        Self {
            start_block_number,
            hashes: hashes.into(),
            oldest_read: None,
        }
    }

    /// Lowers `oldest_read` to each block number that is looked up.
    pub(super) const fn recording(mut self, oldest_read: &'a Cell<u64>) -> Self {
        self.oldest_read = Some(oldest_read);
        self
    }

    pub(super) fn get(&self, block_number: u64) -> Option<B256> {
        if let Some(oldest) = self.oldest_read {
            oldest.set(oldest.get().min(block_number));
        }
        let index = usize::try_from(block_number.checked_sub(self.start_block_number)?).ok()?;
        self.hashes.get(index).copied()
    }
}

/// An EVM database implementation backed by witness data.
///
/// This struct implements the [`Database`] trait, allowing the EVM to execute
/// transactions using:
///  - Account and storage slot data provided by a [`StatelessTrie`] implementation.
///  - Bytecode and ancestor block hashes provided by in-memory maps.
///
/// This is designed for stateless execution scenarios where direct access to a full node's
/// database is not available or desired.
#[derive(Debug)]
#[allow(clippy::redundant_pub_crate)]
pub(super) struct WitnessDatabase<'a, T, const BLOCK_CACHE: bool = false>
where
    T: StatelessTrie,
{
    /// Contiguous window of ancestor block hashes used to service the `BLOCKHASH` opcode.
    /// The window's contiguity is verified by the caller against the parent chain.
    block_hashes: AncestorHashes<'a>,
    /// Map of code hashes to bytecode.
    /// Used to fetch contract code needed during execution.
    bytecode: BTreeMap<B256, Bytecode>,
    /// The sparse Merkle Patricia Trie containing account and storage state.
    /// This is used to provide account/storage values during EVM execution.
    /// TODO: Ideally we do not have this trie and instead a simple map.
    /// TODO: Then as a corollary we can avoid unnecessary hashing in `Database::get_storage`
    /// TODO: and `Database::get_account` without needing to cache the hashed Addresses and Keys
    trie: &'a T,
}

impl<'a, T> WitnessDatabase<'a, T>
where
    T: StatelessTrie,
{
    /// Strict replay uses one block-local cache above the executor's batch cache.
    /// Direct execution has no such layer and keeps caching storage reads.
    #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
    pub(super) fn with_block_cache(self) -> WitnessDatabase<'a, T, true> {
        WitnessDatabase {
            block_hashes: self.block_hashes,
            bytecode: self.bytecode,
            trie: self.trie,
        }
    }

    /// Creates a new [`WitnessDatabase`] instance.
    ///
    /// # Assumptions
    ///
    /// This function assumes:
    /// 1. The provided `trie` has been populated with state data consistent with a known state root
    ///    (e.g., using witness data and verifying against a parent block's state root).
    /// 2. The `bytecode` map contains all bytecode corresponding to code hashes present in the
    ///    account data within the `trie`.
    /// 3. The `ancestor_hashes` map contains hashes for a contiguous sequence of completed
    ///    ancestor blocks ending at `current_block - 1`; the current block is never part of the
    ///    set, and evm2 only ever observes the most recent 256 entries (see
    ///    [`Database::get_block_hash`] on this type for the exact window contract). The caller is
    ///    responsible for verifying contiguity; no 256-entry limit is enforced here, and any
    ///    older entries are simply never queried.
    pub(super) const fn new(
        trie: &'a T,
        bytecode: BTreeMap<B256, Bytecode>,
        ancestor_hashes: AncestorHashes<'a>,
    ) -> Self {
        Self {
            trie,
            block_hashes: ancestor_hashes,
            bytecode,
        }
    }
}

impl<T, const BLOCK_CACHE: bool> Database for WitnessDatabase<'_, T, BLOCK_CACHE>
where
    T: StatelessTrie,
{
    /// The database error type.
    type Error = ProviderError;

    #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
    fn storage_reads_cached_by_caller(&self) -> bool {
        BLOCK_CACHE
    }

    // The SP1 cache can use our checked contiguous window directly.
    #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
    fn has_block_hash_window(&self) -> bool {
        true
    }

    /// Get basic account information by hashing the address and looking up the account RLP
    /// in the underlying [`StatelessTrie`] implementation.
    ///
    /// Returns `Ok(None)` if the account is not found in the trie.
    fn get_account(&mut self, address: &Address) -> Result<Option<AccountInfo>, Self::Error> {
        Ok(self.trie.account(*address)?.map(|account| {
            AccountInfo::new(account.balance, account.nonce, account.code_hash, None)
        }))
    }

    /// Get storage value of an account at a specific slot.
    ///
    /// Returns `U256::ZERO` if the slot is not found in the trie.
    fn get_storage(&mut self, address: &Address, slot: &U256) -> Result<U256, Self::Error> {
        self.trie.storage(*address, *slot)
    }

    /// Get account code by its hash from the provided bytecode map.
    ///
    /// Returns an error if the bytecode for the given hash is not found in the map.
    fn get_code_by_hash(&mut self, code_hash: &B256) -> Result<Bytecode, Self::Error> {
        self.bytecode.get(code_hash).cloned().ok_or_else(|| {
            ProviderError::TrieWitnessError(format!("bytecode for {code_hash} not found"))
        })
    }

    /// Get block hash by block number from the provided ancestor hash window.
    ///
    /// evm2 only queries the database within the 256-block `BLOCKHASH` window.
    /// A missing ancestor therefore means that the witness is incomplete.
    fn get_block_hash(&mut self, number: &U256) -> Result<B256, Self::Error> {
        let block_number = u64::try_from(*number).map_err(|_| {
            ProviderError::TrieWitnessError(format!("block number {number} exceeds u64"))
        })?;
        self.block_hashes
            .get(block_number)
            .ok_or(ProviderError::StateForNumberNotFound(block_number))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExecutionWitness, sparse::SparseState};

    #[test]
    fn block_hash_rejects_missing_and_overflowing_numbers() {
        let (trie, codes) =
            SparseState::new(&ExecutionWitness::default(), alloy_trie::EMPTY_ROOT_HASH).unwrap();
        let hash = B256::repeat_byte(0x42);
        let mut db = WitnessDatabase::new(&trie, codes, AncestorHashes::new(0, vec![hash]));
        assert_eq!(db.get_block_hash(&U256::ZERO).unwrap(), hash);
        assert!(matches!(
            db.get_block_hash(&U256::ONE),
            Err(ProviderError::StateForNumberNotFound(1))
        ));
        // The low 64 bits name the valid ancestor. Truncating would return its hash.
        assert!(db.get_block_hash(&(U256::ONE << 64)).is_err());
    }
}
