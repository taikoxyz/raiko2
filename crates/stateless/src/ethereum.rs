//! Witness-backed replay of Ethereum Mainnet execution payloads for workload benchmarks.

use crate::{
    sparse::SparseState, trie::StatelessTrie, validation::compute_ancestor_hashes,
    witness_db::WitnessDatabase,
};
use alloy_primitives::B256;
use raiko2_primitives::{StatelessInput, StatelessValidationError, WitnessHeader};
use reth_chainspec::EthereumHardforks;
use reth_consensus::{Consensus, HeaderValidator};
use reth_ethereum_consensus::{EthBeaconConsensus, validate_block_post_execution};
use reth_ethereum_primitives::{Block, Receipt};
use reth_evm::{
    ConfigureEvm,
    block::BlockExecutionError,
    execute::{BlockExecutionOutput, Executor},
};
use reth_evm_ethereum::EthEvmConfig;
use reth_primitives_traits::{Block as _, RecoveredBlock, SealedHeader};
use reth_revm::Database;
use reth_trie_common::{HashedPostState, KeccakKeyHasher};
use serde::{Deserialize, Serialize};
use std::fmt::Debug;

const ETHEREUM_MAINNET: u64 = 1;
const BLOCKHASH_WINDOW: usize = 256;

/// Public output shared by native and SP1 replay. Field order defines the bincode wire layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EthereumBlockResult {
    pub chain_id: u64,
    pub block_number: u64,
    pub block_hash: B256,
    pub state_root: B256,
    pub gas_used: u64,
    pub transaction_count: u64,
}

/// Injection point for native observation of canonical Ethereum block execution.
///
/// Implementations must preserve stock Ethereum transaction admission, pre/post system calls
/// and output. The shared validator checks the returned execution commitments and state root.
pub trait EthereumBlockExecutor {
    /// # Errors
    /// Returns the execution error from the canonical block executor.
    fn execute<DB: Database + Debug>(
        &mut self,
        evm_config: &EthEvmConfig,
        block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<BlockExecutionOutput<Receipt>, BlockExecutionError>;
}

struct CanonicalExecutor;

impl EthereumBlockExecutor for CanonicalExecutor {
    fn execute<DB: Database + Debug>(
        &mut self,
        evm_config: &EthEvmConfig,
        block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<BlockExecutionOutput<Receipt>, BlockExecutionError> {
        evm_config.executor(db).execute(block)
    }
}

/// Validate an Ethereum Mainnet execution payload with the stock Ethereum executor.
///
/// # Errors
/// Returns an error if the input lacks valid witness material, the header hash differs from
/// the pinned block hash, or consensus/execution validation fails.
pub fn validate_ethereum_block(
    input: StatelessInput,
    expected_block_hash: B256,
) -> Result<EthereumBlockResult, StatelessValidationError> {
    validate_ethereum_block_with_executor(input, expected_block_hash, &mut CanonicalExecutor)
}

/// Validate an Ethereum Mainnet execution payload with an injected native executor.
///
/// All validation and state-root checks are identical to ordinary replay.
/// # Errors
/// Returns the same validation errors as ordinary replay, and propagates execution failures
/// from the injected executor.
pub fn validate_ethereum_block_with_executor(
    input: StatelessInput,
    expected_block_hash: B256,
    executor: &mut impl EthereumBlockExecutor,
) -> Result<EthereumBlockResult, StatelessValidationError> {
    validate_metadata(&input)?;

    let StatelessInput { block, witness, .. } = input;
    let block_hash = block.header.hash_slow();
    if block_hash != expected_block_hash {
        return Err(StatelessValidationError::Custom(
            "Ethereum block hash differs from pinned hash",
        ));
    }

    let evm_config = EthEvmConfig::mainnet();
    let chain_spec = evm_config.chain_spec();
    let header = &block.header;
    if !chain_spec.is_paris_active_at_block(header.number)
        || !chain_spec.is_cancun_active_at_timestamp(header.timestamp)
        || chain_spec.is_amsterdam_active_at_timestamp(header.timestamp)
        || header.block_access_list_hash.is_some()
        || header.slot_number.is_some()
    {
        return Err(StatelessValidationError::Custom(
            "Ethereum replay supports Cancun through pre-Amsterdam payloads without a block access list",
        ));
    }

    let block = block.seal_unchecked(block_hash);
    let consensus = EthBeaconConsensus::new(chain_spec.clone());
    let parent = validate_parent(block.number, &witness.headers)?;
    consensus.validate_header(block.sealed_header())?;
    consensus.validate_block_pre_execution(&block)?;
    let block = block
        .try_recover()
        .map_err(|_| StatelessValidationError::SignerRecovery)?;
    let ancestor_hashes = compute_ancestor_hashes(&block, &witness.headers)?;
    consensus.validate_header_against_parent(block.sealed_header(), &parent)?;

    let (mut trie, bytecode) = SparseState::new_with_state_pool(&witness, &[], parent.state_root)?;
    let db = WitnessDatabase::new(&trie, bytecode, ancestor_hashes);
    let output = executor
        .execute(&evm_config, &block, db)
        .map_err(|err| StatelessValidationError::StatelessExecutionFailed(err.to_string()))?;

    validate_block_post_execution(&block, chain_spec.as_ref(), &output.result, None, None)?;

    // The shared trie handles account deletion and per-slot changes. If an existing account was
    // destroyed and re-created, slot changes alone cannot represent the wipe of its old storage.
    if output.state.state.values().any(|account| {
        account.was_destroyed() && account.original_info.is_some() && account.info.is_some()
    }) {
        return Err(StatelessValidationError::Custom(
            "Ethereum replay does not support wiping storage of a surviving account",
        ));
    }
    let post_state = HashedPostState::from_bundle_state::<KeccakKeyHasher>(&output.state.state);
    let state_root = trie.calculate_state_root(post_state)?;
    if state_root != block.state_root {
        return Err(StatelessValidationError::PostStateRootMismatch {
            got: state_root,
            expected: block.state_root,
        });
    }

    Ok(EthereumBlockResult {
        chain_id: ETHEREUM_MAINNET,
        block_number: block.number,
        block_hash,
        state_root,
        gas_used: output.gas_used,
        transaction_count: block.body().transactions.len() as u64,
    })
}

fn validate_metadata(input: &StatelessInput) -> Result<(), StatelessValidationError> {
    if input.chain_spec.chain_id() != ETHEREUM_MAINNET || input.chain_spec.is_taiko() {
        return Err(StatelessValidationError::Custom(
            "Ethereum replay requires Mainnet chain 1",
        ));
    }
    if !input.chain_spec.rpc.is_empty() || input.chain_spec.beacon_rpc.is_some() {
        return Err(StatelessValidationError::Custom(
            "Ethereum input must be endpoint-free",
        ));
    }
    if !input.accounts.is_empty() {
        return Err(StatelessValidationError::Custom(
            "Ethereum input must omit host accounts",
        ));
    }
    if !input.witness.state_indices.is_empty() {
        return Err(StatelessValidationError::Custom(
            "Ethereum input must contain its own state nodes",
        ));
    }
    Ok(())
}

fn validate_parent(
    child_number: u64,
    ancestors: &[WitnessHeader],
) -> Result<SealedHeader, StatelessValidationError> {
    if ancestors.len() > BLOCKHASH_WINDOW {
        return Err(StatelessValidationError::AncestorHeaderLimitExceeded {
            count: ancestors.len(),
            limit: BLOCKHASH_WINDOW,
        });
    }
    let parent = ancestors
        .last()
        .ok_or(StatelessValidationError::MissingAncestorHeader)?;
    for ancestor in ancestors {
        let full = ancestor
            .full_header()
            .ok_or(StatelessValidationError::CompactAncestorHeaderUnsupported)?;
        if full.number >= child_number
            || full.number != ancestor.number
            || full.parent_hash != ancestor.parent_hash
            || full.timestamp != ancestor.timestamp
            || full.hash_slow() != ancestor.hash
        {
            return Err(StatelessValidationError::InvalidAncestorChain);
        }
    }
    let header = parent
        .full_header()
        .ok_or(StatelessValidationError::CompactAncestorHeaderUnsupported)?;
    Ok(SealedHeader::new(header.clone(), parent.hash))
}

#[cfg(test)]
mod tests;
