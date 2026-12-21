#[cfg(feature = "mpt-metrics")]
use crate::MptWorkloadMetrics;
use crate::{
    sparse::{SparseState, WitnessCodePool},
    trie::StatelessTrie,
    witness_db::{AncestorHashes, WitnessDatabase},
};
use alethia_reth_block::{
    config::{TaikoEvmConfig, TaikoNextBlockEnvAttributes},
    derived_block::{assemble_filtered_block, execute_derived_block},
};
use alethia_reth_chainspec::{hardfork::TaikoHardforks, spec::TaikoChainSpec};
use alethia_reth_consensus::validation::{
    TaikoBeaconConsensus, TaikoBlockReader, validate_anchor_transaction_in_block,
};
use alethia_reth_primitives::transaction::is_allowed_tx_type;
use alloy_consensus::{BlockHeader, Header, TxReceipt, proofs, transaction::Recovered};
use alloy_eips::eip7928::bal::Bal;
use alloy_primitives::{Address, B256, U256};
use raiko2_primitives::{
    ExecutionWitness, StatelessValidationError, WitnessHeader, WitnessStateNode,
};
use reth_consensus::{Consensus, ConsensusError, HeaderValidator};
use reth_consensus_common::validation::validate_block_pre_execution;
use reth_ethereum_consensus::validate_block_post_execution;
use reth_ethereum_primitives::{Block, BlockBody, Receipt, TransactionSigned};
use reth_evm::{ConfigureEvm, block::BlockExecutionError, execute::Executor};
use reth_execution_types::BlockExecutionResult;
use reth_primitives_traits::{Block as _, RecoveredBlock, SealedHeader, SignerRecoverable};
use reth_trie_common::{HashedPostState, KeccakKeyHasher};
use std::sync::Arc;

/// Injection point for derived-block execution during stateless reconstruction.
///
/// Candidate reconstruction enforces the legacy Unzen boundary before execution; storage changes are
/// ordinary per-slot deltas applied to the witnessed parent state.
pub trait DerivedBlockExecutor {
    /// Executes the prepared candidate block against the witness-backed database.
    ///
    /// # Errors
    ///
    /// Returns the block executor's error when the candidate cannot be executed.
    fn execute<DB: reth_revm::Database + std::fmt::Debug>(
        &mut self,
        evm_config: &TaikoEvmConfig,
        parent_header: &SealedHeader,
        derived_block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<alethia_reth_block::derived_block::DerivedBlockExecutionOutcome, BlockExecutionError>;
}

#[derive(Debug, Default)]
struct AlethiaDerivedBlockExecutor;

impl DerivedBlockExecutor for AlethiaDerivedBlockExecutor {
    fn execute<DB: reth_revm::Database + std::fmt::Debug>(
        &mut self,
        evm_config: &TaikoEvmConfig,
        parent_header: &SealedHeader,
        derived_block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<alethia_reth_block::derived_block::DerivedBlockExecutionOutcome, BlockExecutionError>
    {
        execute_derived_block(evm_config, parent_header, derived_block, db)
    }
}

/// Performs stateless validation of a block using the provided witness data.
///
/// # Errors
///
/// Returns `StatelessValidationError` when witness data is invalid, consensus checks fail,
/// or the computed post-state root mismatches.
#[inline]
pub fn validate_block(
    block: Block,
    witness: &ExecutionWitness,
    chain_spec: &Arc<TaikoChainSpec>,
    config: &TaikoEvmConfig,
) -> Result<B256, StatelessValidationError> {
    validate_block_with_ancestor_headers(block, witness, &witness.headers, chain_spec, config)
}

/// Performs stateless validation of a block using an externally supplied ancestor header window.
///
/// This is the proposal-path variant used when a contiguous sequence of blocks shares a single
/// rolling ancestor window rather than embedding the same headers inside each witness.
///
/// # Errors
///
/// Returns `StatelessValidationError` when ancestor headers are invalid, witness data is invalid,
/// consensus checks fail, or the computed post-state root mismatches.
#[inline]
pub fn validate_block_with_ancestor_headers(
    block: Block,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    chain_spec: &Arc<TaikoChainSpec>,
    config: &TaikoEvmConfig,
) -> Result<B256, StatelessValidationError> {
    validate_block_with_witness_resources(block, witness, ancestor_headers, &[], chain_spec, config)
}

/// Performs stateless validation of a block using ancestor overrides and a proposal-level shared
/// state node pool.
///
/// # Errors
///
/// Returns `StatelessValidationError` when ancestor headers are invalid, witness data is invalid,
/// consensus checks fail, or the computed post-state root mismatches.
#[inline]
pub fn validate_block_with_witness_resources(
    block: Block,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
    chain_spec: &Arc<TaikoChainSpec>,
    config: &TaikoEvmConfig,
) -> Result<B256, StatelessValidationError> {
    validate_block_with_pooled_witness(
        block,
        BlockWitness {
            witness,
            shared_state_nodes,
            code_pool: &WitnessCodePool::default(),
            code_indices: &[],
        },
        ancestor_headers,
        chain_spec,
        config,
    )
}

pub(crate) fn decode_recovered_block(
    block: Block,
) -> Result<RecoveredBlock<Block>, StatelessValidationError> {
    block
        .try_into_recovered()
        .map_err(|_| StatelessValidationError::SignerRecovery)
}

pub(crate) fn determine_pre_state_root(
    headers: &[WitnessHeader],
) -> Result<B256, StatelessValidationError> {
    match headers.last() {
        Some(prev_header) => prev_header
            .full_header()
            .map(|header| header.state_root)
            .ok_or(StatelessValidationError::HeaderDeserializationFailed),
        None => Err(StatelessValidationError::MissingAncestorHeader),
    }
}

/// Read a parent-state storage slot from witness material.
///
/// # Errors
///
/// Returns an error if the ancestor header or witness cannot prove the requested storage.
pub fn read_parent_storage_with_witness_resources(
    address: Address,
    slot: U256,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
) -> Result<U256, StatelessValidationError> {
    read_parent_storage_core(address, slot, witness, ancestor_headers, shared_state_nodes)
        .map(|(value, _)| value)
}

/// Reads a parent-state slot and returns MPT work measured by that same sparse-state read.
///
/// # Errors
///
/// Returns the same witness, storage proof, and MPT observation errors as the ordinary reader.
#[cfg(feature = "mpt-metrics")]
pub fn read_parent_storage_with_mpt_metrics(
    address: Address,
    slot: U256,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
) -> Result<(U256, MptWorkloadMetrics), StatelessValidationError> {
    let (value, trie) =
        read_parent_storage_core(address, slot, witness, ancestor_headers, shared_state_nodes)?;
    Ok((value, trie.mpt_workload_metrics()))
}

fn read_parent_storage_core(
    address: Address,
    slot: U256,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
) -> Result<(U256, SparseState), StatelessValidationError> {
    let pre_state_root = determine_pre_state_root(ancestor_headers)?;
    let (mut trie, _) =
        SparseState::new_with_state_pool(witness, shared_state_nodes, pre_state_root)?;
    let value = trie
        .storage_from_witness(address, slot)
        .map_err(|err| StatelessValidationError::StatelessExecutionFailed(err.to_string()))?;
    Ok((value, trie))
}

// Compact witness headers carry host-trusted hash/timestamp metadata (see `WitnessHeader` docs);
// every consensus path must funnel through this rejection before that metadata could be consumed.
fn ensure_full_ancestor_headers(
    ancestor_headers: &[WitnessHeader],
) -> Result<(), StatelessValidationError> {
    if ancestor_headers
        .iter()
        .any(|header| header.full_header().is_none())
    {
        return Err(StatelessValidationError::CompactAncestorHeaderUnsupported);
    }

    Ok(())
}

fn ensure_unzen_active(
    chain_spec: &TaikoChainSpec,
    timestamp: u64,
) -> Result<(), StatelessValidationError> {
    if !chain_spec.is_unzen_active(timestamp) {
        return Err(StatelessValidationError::Custom(
            "only Unzen and later blocks are supported",
        ));
    }
    Ok(())
}

fn ensure_supported_parent_beacon_block_root(
    parent_beacon_block_root: Option<B256>,
) -> Result<(), StatelessValidationError> {
    if parent_beacon_block_root.is_some_and(|root| !root.is_zero()) {
        return Err(StatelessValidationError::Custom(
            "non-zero parent_beacon_block_root is unsupported on Taiko",
        ));
    }

    Ok(())
}

fn ensure_canonical_parent_beacon_block_root(
    parent_beacon_block_root: Option<B256>,
) -> Result<(), StatelessValidationError> {
    ensure_supported_parent_beacon_block_root(parent_beacon_block_root)?;

    if parent_beacon_block_root != Some(B256::ZERO) {
        return Err(StatelessValidationError::Custom(
            "parent_beacon_block_root does not match the active Taiko fork",
        ));
    }

    Ok(())
}

fn sealed_parent_header(
    ancestor_headers: &[WitnessHeader],
) -> Result<SealedHeader, StatelessValidationError> {
    ancestor_headers
        .last()
        .and_then(|header| {
            header
                .full_header()
                .cloned()
                .map(|full| SealedHeader::new(full, header.hash))
        })
        .ok_or(StatelessValidationError::MissingAncestorHeader)
}

fn map_block_execution_error(err: &BlockExecutionError) -> StatelessValidationError {
    StatelessValidationError::StatelessExecutionFailed(err.to_string())
}

/// Reject blocks whose first (anchor) transaction executed but reverted.
///
/// Prover-mode execution treats `execute_transaction` Ok as "committed" even when the
/// EVM result is a revert (receipt status = false). A reverted anchor leaves no valid
/// checkpoint binding; fail closed here for driver parity and defense-in-depth.
fn ensure_anchor_receipt_success(receipts: &[Receipt]) -> Result<(), StatelessValidationError> {
    let receipt = receipts.first().ok_or_else(|| {
        StatelessValidationError::StatelessExecutionFailed(
            "missing anchor transaction receipt".to_string(),
        )
    })?;
    if !receipt.status() {
        return Err(StatelessValidationError::StatelessExecutionFailed(
            "anchor transaction execution did not succeed".to_string(),
        ));
    }
    Ok(())
}

/// Filtered block execution artifacts returned by txlist-driven reconstruction.
#[derive(Debug)]
pub struct FilteredBlockExecutionOutcome {
    /// The block assembled from transactions that were actually committed.
    pub filtered_block: RecoveredBlock<Block>,
    /// The execution result produced while building the filtered block.
    pub execution_result: BlockExecutionResult<Receipt>,
    /// The hashed post-state after execution.
    pub hashed_state: HashedPostState,
}

#[cfg(feature = "mpt-metrics")]
type ReconstructionCoreOutput = (FilteredBlockExecutionOutcome, MptWorkloadMetrics);
#[cfg(not(feature = "mpt-metrics"))]
type ReconstructionCoreOutput = FilteredBlockExecutionOutcome;

fn build_derived_block(
    parent_header: &SealedHeader,
    anchor_tx: Recovered<TransactionSigned>,
    transactions: Vec<TransactionSigned>,
    block_env: TaikoNextBlockEnvAttributes,
) -> RecoveredBlock<Block> {
    let mut block_transactions = Vec::with_capacity(transactions.len() + 1);
    let mut senders = Vec::with_capacity(block_transactions.capacity());

    senders.push(anchor_tx.signer());
    block_transactions.push(anchor_tx.into_inner());

    for tx in transactions {
        if !is_allowed_tx_type(&tx) {
            continue;
        }
        if let Ok(recovered_tx) = tx.try_into_recovered() {
            senders.push(recovered_tx.signer());
            block_transactions.push(recovered_tx.into_inner());
        }
    }

    let body = BlockBody {
        transactions: block_transactions,
        ommers: Vec::default(),
        withdrawals: Some(Vec::default().into()),
    };
    let header = Header {
        parent_hash: parent_header.hash(),
        number: parent_header.number + 1,
        timestamp: block_env.timestamp,
        beneficiary: block_env.suggested_fee_recipient,
        gas_limit: block_env.gas_limit,
        base_fee_per_gas: Some(block_env.base_fee_per_gas),
        mix_hash: block_env.prev_randao,
        extra_data: block_env.extra_data,
        parent_beacon_block_root: block_env.parent_beacon_block_root,
        transactions_root: proofs::calculate_transaction_root(body.transactions.as_slice()),
        ommers_hash: body.calculate_ommers_root(),
        withdrawals_root: body.calculate_withdrawals_root(),
        ..Default::default()
    };

    RecoveredBlock::new_unhashed(Block { header, body }, senders)
}

/// Reconstruct a candidate block from a transaction sequence using the witness-backed pre-state.
///
/// The `anchor_tx` is always executed first and is treated as fatal if it cannot be executed.
/// All transactions in `transactions` are treated as non-anchor candidates:
/// disallowed EIP-4844 candidates are dropped before recovery or execution; unrecoverable or invalid
/// transactions are skipped, while committed transactions are recorded in the generated block body.
///
/// # Errors
///
/// Returns an error if the witness pre-state cannot be materialized, the EVM block builder fails,
/// the anchor transaction fails, or the reconstructed block fails consensus/post-state validation.
#[allow(clippy::too_many_arguments)]
pub fn reconstruct_block_from_transactions_with_witness_resources(
    anchor_tx: Recovered<TransactionSigned>,
    transactions: Vec<TransactionSigned>,
    block_env: TaikoNextBlockEnvAttributes,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
    chain_spec: &Arc<TaikoChainSpec>,
    evm_config: &TaikoEvmConfig,
) -> Result<FilteredBlockExecutionOutcome, StatelessValidationError> {
    reconstruct_block_from_transactions_with_executor_and_witness_resources(
        anchor_tx,
        transactions,
        block_env,
        witness,
        ancestor_headers,
        shared_state_nodes,
        chain_spec,
        evm_config,
        &mut AlethiaDerivedBlockExecutor,
    )
}

/// Reconstructs a candidate block while delegating only the prepared derived-block execution.
///
/// Sparse-state creation, state-root calculation, block assembly, and consensus validation remain
/// owned by this function.
///
/// # Errors
///
/// Returns the same validation errors as the ordinary reconstruction entrypoint.
#[allow(clippy::too_many_arguments)]
pub fn reconstruct_block_from_transactions_with_executor_and_witness_resources<E>(
    anchor_tx: Recovered<TransactionSigned>,
    transactions: Vec<TransactionSigned>,
    block_env: TaikoNextBlockEnvAttributes,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
    chain_spec: &Arc<TaikoChainSpec>,
    evm_config: &TaikoEvmConfig,
    executor: &mut E,
) -> Result<FilteredBlockExecutionOutcome, StatelessValidationError>
where
    E: DerivedBlockExecutor,
{
    let output = reconstruct_block_from_transactions_core(
        anchor_tx,
        transactions,
        block_env,
        witness,
        ancestor_headers,
        shared_state_nodes,
        chain_spec,
        evm_config,
        executor,
    )?;
    #[cfg(feature = "mpt-metrics")]
    return Ok(output.0);
    #[cfg(not(feature = "mpt-metrics"))]
    return Ok(output);
}

/// Reconstructs a candidate block and returns host-only MPT workload counters.
///
/// # Errors
///
/// Returns the same validation errors as the ordinary reconstruction entrypoint.
#[cfg(feature = "mpt-metrics")]
#[allow(clippy::too_many_arguments)]
pub fn reconstruct_block_from_transactions_with_mpt_metrics(
    anchor_tx: Recovered<TransactionSigned>,
    transactions: Vec<TransactionSigned>,
    block_env: TaikoNextBlockEnvAttributes,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
    chain_spec: &Arc<TaikoChainSpec>,
    evm_config: &TaikoEvmConfig,
) -> Result<(FilteredBlockExecutionOutcome, MptWorkloadMetrics), StatelessValidationError> {
    reconstruct_block_from_transactions_core(
        anchor_tx,
        transactions,
        block_env,
        witness,
        ancestor_headers,
        shared_state_nodes,
        chain_spec,
        evm_config,
        &mut AlethiaDerivedBlockExecutor,
    )
}

/// Reconstructs with an injected executor and returns host-only MPT workload counters.
///
/// # Errors
///
/// Returns the same validation errors as the ordinary reconstruction entrypoint.
#[cfg(feature = "mpt-metrics")]
#[allow(clippy::too_many_arguments)]
pub fn reconstruct_block_from_transactions_with_executor_and_mpt_metrics<E>(
    anchor_tx: Recovered<TransactionSigned>,
    transactions: Vec<TransactionSigned>,
    block_env: TaikoNextBlockEnvAttributes,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
    chain_spec: &Arc<TaikoChainSpec>,
    evm_config: &TaikoEvmConfig,
    executor: &mut E,
) -> Result<(FilteredBlockExecutionOutcome, MptWorkloadMetrics), StatelessValidationError>
where
    E: DerivedBlockExecutor,
{
    reconstruct_block_from_transactions_core(
        anchor_tx,
        transactions,
        block_env,
        witness,
        ancestor_headers,
        shared_state_nodes,
        chain_spec,
        evm_config,
        executor,
    )
}

#[allow(clippy::too_many_arguments)]
fn reconstruct_block_from_transactions_core<E>(
    anchor_tx: Recovered<TransactionSigned>,
    transactions: Vec<TransactionSigned>,
    block_env: TaikoNextBlockEnvAttributes,
    witness: &ExecutionWitness,
    ancestor_headers: &[WitnessHeader],
    shared_state_nodes: &[WitnessStateNode],
    chain_spec: &Arc<TaikoChainSpec>,
    evm_config: &TaikoEvmConfig,
    executor: &mut E,
) -> Result<ReconstructionCoreOutput, StatelessValidationError>
where
    E: DerivedBlockExecutor,
{
    ensure_unzen_active(chain_spec, block_env.timestamp)?;
    if chain_spec.is_etna_active(block_env.timestamp) {
        return Err(StatelessValidationError::Custom(
            "Etna committed blocks require strict supplied-block validation",
        ));
    }
    ensure_supported_parent_beacon_block_root(block_env.parent_beacon_block_root)?;

    let parent_header = sealed_parent_header(ancestor_headers)?;
    let pre_state_root = determine_pre_state_root(ancestor_headers)?;
    let ancestor_hashes = compute_next_block_ancestor_hashes(ancestor_headers)?;
    let derived_block = build_derived_block(&parent_header, anchor_tx, transactions, block_env);

    let (mut trie, bytecode) =
        SparseState::new_with_state_pool(witness, shared_state_nodes, pre_state_root)?;

    let db = WitnessDatabase::new(&trie, bytecode, ancestor_hashes);
    let mut execution_outcome = executor
        .execute(evm_config, &parent_header, &derived_block, db)
        .map_err(|err| map_block_execution_error(&err))?;
    ensure_anchor_receipt_success(&execution_outcome.execution_result.receipts)?;
    // Assembly consumes the outcome. Retain the post-state and receipts for the caller.
    let hashed_state = std::mem::take(&mut execution_outcome.hashed_state);
    let state_root = trie.calculate_state_root(hashed_state.clone())?;
    let execution_result = execution_outcome.execution_result.clone();
    #[cfg(feature = "mpt-metrics")]
    let mpt_workload_metrics = trie.mpt_workload_metrics();
    let filtered_block = assemble_filtered_block(
        evm_config,
        &parent_header,
        &derived_block,
        execution_outcome,
        state_root,
    )
    .map_err(|err| map_block_execution_error(&err))?;

    let outcome = FilteredBlockExecutionOutcome {
        filtered_block,
        execution_result,
        hashed_state,
    };

    validate_block_consensus(chain_spec, &outcome.filtered_block, ancestor_headers)?;
    validate_block_post_execution(
        &outcome.filtered_block,
        chain_spec.as_ref(),
        &outcome.execution_result,
        None,
        None,
    )
    .map_err(StatelessValidationError::ConsensusValidationFailed)?;
    validate_anchor_transaction_in_block(&outcome.filtered_block, chain_spec.as_ref())
        .map_err(StatelessValidationError::ConsensusValidationFailed)?;

    #[cfg(feature = "mpt-metrics")]
    return Ok((outcome, mpt_workload_metrics));
    #[cfg(not(feature = "mpt-metrics"))]
    return Ok(outcome);
}

fn execute_block<T>(
    current_block: &RecoveredBlock<Block>,
    resources: BlockWitness<'_>,
    chain_spec: &TaikoChainSpec,
    evm_config: &TaikoEvmConfig,
    ancestor_hashes: AncestorHashes,
    pre_state_root: B256,
) -> Result<B256, StatelessValidationError>
where
    T: StatelessTrie,
{
    // First verify that the pre-state reads are correct
    let (mut trie, mut bytecode) = T::new_with_state_pool(
        resources.witness,
        resources.shared_state_nodes,
        pre_state_root,
    )?;
    // Restrict lookup to this block, even when adjacent blocks use the same code pool.
    resources
        .code_pool
        .add_to_block(resources.code_indices, &mut bytecode)?;

    // Create an in-memory database that will use the reads to validate the block
    let db = WitnessDatabase::new(&trie, bytecode, ancestor_hashes);

    // Strict replay executes every committed transaction. Take the BAL before consuming
    // the executor so post-execution validation compares an independently computed hash.
    let mut executor = evm_config.executor(db);
    let output = executor
        .execute_one(current_block)
        .map_err(|e| StatelessValidationError::StatelessExecutionFailed(e.to_string()))?;
    if !chain_spec.is_etna_active(current_block.timestamp) {
        ensure_anchor_receipt_success(&output.receipts)?;
    }

    let bal_hash = if let Some(list) = executor.take_bal() {
        let bal = Bal::from(list);
        bal.validate_gas_limit(current_block.gas_limit())
            .map_err(ConsensusError::from)?;
        Some(bal.compute_hash())
    } else {
        None
    };
    validate_block_post_execution(current_block, chain_spec, &output, None, bal_hash)
        .map_err(StatelessValidationError::ConsensusValidationFailed)?;

    if !chain_spec.is_etna_active(current_block.timestamp) {
        validate_anchor_transaction_in_block(current_block, chain_spec)
            .map_err(StatelessValidationError::ConsensusValidationFailed)?;
    }

    // Compute and check the post state root
    let bundle = executor.into_state().take_bundle();
    let hashed_state = HashedPostState::from_bundle_state::<KeccakKeyHasher>(&bundle.state);
    let state_root = trie.calculate_state_root(hashed_state)?;
    if state_root != current_block.state_root {
        return Err(StatelessValidationError::PostStateRootMismatch {
            got: state_root,
            expected: current_block.state_root,
        });
    }

    // Return block hash
    Ok(current_block.hash())
}

/// The witness and the range resources available to one block.
#[derive(Clone, Copy)]
pub struct BlockWitness<'a> {
    pub witness: &'a ExecutionWitness,
    pub shared_state_nodes: &'a [WitnessStateNode],
    pub code_pool: &'a WitnessCodePool,
    pub code_indices: &'a [u32],
}

/// Validate a supplied block with its own view of the shared state and bytecode.
///
/// # Errors
/// Rejects invalid witness references, consensus violations and execution mismatches.
pub fn validate_block_with_pooled_witness(
    current_block: Block,
    resources: BlockWitness<'_>,
    ancestor_headers: &[WitnessHeader],
    chain_spec: &Arc<TaikoChainSpec>,
    evm_config: &TaikoEvmConfig,
) -> Result<B256, StatelessValidationError> {
    ensure_unzen_active(chain_spec, current_block.header.timestamp)?;
    let current_block = decode_recovered_block(current_block)?;

    // Validate block against pre-execution consensus rules
    validate_block_consensus(chain_spec, &current_block, ancestor_headers)?;

    // Check that the ancestor headers form a contiguous chain and are not just random headers.
    let ancestor_hashes = compute_ancestor_hashes(&current_block, ancestor_headers)?;

    // Get the last ancestor header and retrieve its state root.
    //
    // There should be at least one ancestor header, this is because we need the parent header to
    // retrieve the previous state root.
    // The edge case here would be the genesis block, but we do not create proofs for the genesis
    // block.
    let pre_state_root = determine_pre_state_root(ancestor_headers)?;

    execute_block::<SparseState>(
        &current_block,
        resources,
        chain_spec.as_ref(),
        evm_config,
        ancestor_hashes,
        pre_state_root,
    )
}

#[derive(Debug, Clone)]
struct WitnessTaikoBlockReader {
    timestamps_by_hash: Vec<(B256, u64)>,
}

impl WitnessTaikoBlockReader {
    fn from_headers(headers: &[WitnessHeader]) -> Self {
        let timestamps_by_hash = headers
            .iter()
            .map(|header| (header.hash, header.timestamp))
            .collect();

        Self { timestamps_by_hash }
    }
}

impl TaikoBlockReader for WitnessTaikoBlockReader {
    fn block_timestamp_by_hash(&self, hash: B256) -> Option<u64> {
        self.timestamps_by_hash
            .iter()
            .rev()
            .find_map(|(candidate, timestamp)| (*candidate == hash).then_some(*timestamp))
    }
}

pub(crate) fn validate_block_consensus(
    chain_spec: &Arc<TaikoChainSpec>,
    block: &RecoveredBlock<Block>,
    ancestor_headers: &[WitnessHeader],
) -> Result<(), StatelessValidationError> {
    if chain_spec.is_etna_active(block.header().timestamp()) {
        if block
            .header()
            .parent_beacon_block_root
            .is_none_or(|root| root.is_zero())
        {
            return Err(StatelessValidationError::Custom(
                "Etna requires a non-zero parent_beacon_block_root",
            ));
        }
    } else {
        ensure_canonical_parent_beacon_block_root(block.header().parent_beacon_block_root)?;
    }
    ensure_full_ancestor_headers(ancestor_headers)?;

    let parent_header = ancestor_headers
        .last()
        .and_then(|header| {
            header
                .full_header()
                .cloned()
                .map(|full| SealedHeader::new(full, header.hash))
        })
        .ok_or(StatelessValidationError::MissingAncestorHeader)?;
    if chain_spec.is_shasta_active(block.header().timestamp())
        && parent_header.number() != 0
        && ancestor_headers.len() < 2
    {
        return Err(StatelessValidationError::MissingAncestorHeader);
    }

    let block_reader = Arc::new(WitnessTaikoBlockReader::from_headers(ancestor_headers));
    let consensus = TaikoBeaconConsensus::new(chain_spec.clone(), block_reader);

    consensus.validate_header(block.sealed_header())?;

    consensus.validate_header_against_parent(block.sealed_header(), &parent_header)?;

    <TaikoBeaconConsensus as Consensus<Block>>::validate_body_against_header(
        &consensus,
        block.body(),
        block.sealed_header(),
    )?;

    validate_block_pre_execution(block, chain_spec.as_ref())?;

    consensus.validate_block_pre_execution(block)?;

    Ok(())
}

pub(crate) fn compute_ancestor_hashes(
    current_block: &RecoveredBlock<Block>,
    ancestor_headers: &[WitnessHeader],
) -> Result<AncestorHashes, StatelessValidationError> {
    compute_ancestor_hashes_for_child(
        current_block.number(),
        current_block.parent_hash(),
        ancestor_headers,
    )
}

fn compute_next_block_ancestor_hashes(
    ancestor_headers: &[WitnessHeader],
) -> Result<AncestorHashes, StatelessValidationError> {
    let parent_header = ancestor_headers
        .last()
        .ok_or(StatelessValidationError::MissingAncestorHeader)?;

    compute_ancestor_hashes_for_child(
        parent_header.number + 1,
        parent_header.hash,
        ancestor_headers,
    )
}

fn compute_ancestor_hashes_for_child(
    mut child_number: u64,
    mut child_parent_hash: B256,
    ancestor_headers: &[WitnessHeader],
) -> Result<AncestorHashes, StatelessValidationError> {
    ensure_full_ancestor_headers(ancestor_headers)?;

    for parent_header in ancestor_headers.iter().rev() {
        if child_parent_hash != parent_header.hash || parent_header.number + 1 != child_number {
            return Err(StatelessValidationError::InvalidAncestorChain);
        }

        child_number = parent_header.number;
        child_parent_hash = parent_header.parent_hash;
    }

    let Some(start_block_number) = ancestor_headers.first().map(|header| header.number) else {
        return Ok(AncestorHashes::default());
    };

    Ok(AncestorHashes::new(
        start_block_number,
        ancestor_headers.iter().map(|header| header.hash).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        build_derived_block, ensure_anchor_receipt_success,
        reconstruct_block_from_transactions_with_witness_resources, validate_block,
    };
    use alethia_reth_block::config::TaikoEvmConfig;
    use alethia_reth_block::config::TaikoNextBlockEnvAttributes;
    use alethia_reth_chainspec::{TAIKO_DEVNET, TAIKO_MAINNET};
    use alethia_reth_consensus::validation::{ANCHOR_V3_V4_GAS_LIMIT, ANCHOR_V4_SELECTOR};
    use alloy_consensus::{
        Header, SignableTransaction, TrieAccount, TxEip1559, TxEip4844, constants::KECCAK_EMPTY,
        proofs, transaction::Recovered,
    };
    use alloy_primitives::{Address, Bytes, Signature, TxKind, U256, keccak256};
    use alloy_signer_local::PrivateKeySigner;
    use alloy_trie::EMPTY_ROOT_HASH;
    use raiko2_primitives::{
        ExecutionWitness, StatelessValidationError, WitnessHeader, WitnessStateNode,
    };
    use reth_consensus::ConsensusError;
    use reth_ethereum_primitives::{Block, BlockBody, TransactionSigned};
    use reth_primitives_traits::{SealedHeader, SignerRecoverable};
    use risc0_ethereum_trie::Trie;

    fn empty_shanghai_body() -> BlockBody {
        BlockBody {
            withdrawals: Some(Default::default()),
            ..Default::default()
        }
    }

    fn shanghai_header(number: u64, timestamp: u64, parent_hash: alloy_primitives::B256) -> Header {
        let body = empty_shanghai_body();
        let mut header = Header {
            number,
            timestamp,
            parent_hash,
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(1),
            extra_data: shasta_extra_data(),
            parent_beacon_block_root: Some(alloy_primitives::B256::ZERO),
            ..Default::default()
        };

        header.transactions_root = proofs::calculate_transaction_root(body.transactions.as_slice());
        header.ommers_hash = body.calculate_ommers_root();
        header.withdrawals_root = body.calculate_withdrawals_root();

        header
    }

    fn witness_from_state_nodes(
        state_nodes: Vec<Bytes>,
        state_root: alloy_primitives::B256,
    ) -> ExecutionWitness {
        let header = Header {
            number: 0,
            state_root,
            ..Default::default()
        };
        ExecutionWitness {
            state: state_nodes
                .into_iter()
                .map(WitnessStateNode::from_bytes)
                .collect(),
            headers: vec![WitnessHeader::from_header(header)],
            ..Default::default()
        }
    }

    #[cfg(feature = "mpt-metrics")]
    #[test]
    fn parent_storage_read_reports_the_same_value_and_actual_mpt_work() {
        let address = Address::repeat_byte(0x42);
        let slot = U256::from(256);
        let expected = U256::from(17);
        let mut storage = Trie::default();
        storage.insert(
            keccak256(alloy_primitives::B256::from(slot)),
            alloy_rlp::encode(expected),
        );
        let storage_root = storage.hash_slow();

        let mut state = Trie::default();
        state.insert(
            keccak256(address),
            alloy_rlp::encode(TrieAccount {
                nonce: 0,
                balance: U256::ZERO,
                storage_root,
                code_hash: KECCAK_EMPTY,
            }),
        );
        let state_root = state.hash_slow();
        let mut nodes = state.rlp_nodes();
        nodes.extend(storage.rlp_nodes());
        let witness = witness_from_state_nodes(nodes, state_root);

        let ordinary = super::read_parent_storage_with_witness_resources(
            address,
            slot,
            &witness,
            &witness.headers,
            &[],
        )
        .expect("ordinary parent storage read");
        let (observed, metrics) = super::read_parent_storage_with_mpt_metrics(
            address,
            slot,
            &witness,
            &witness.headers,
            &[],
        )
        .expect("observed parent storage read");

        assert_eq!(ordinary, expected);
        assert_eq!(observed, ordinary);
        assert_eq!(metrics.account_reads.operations, 1);
        assert_eq!(metrics.storage_reads.operations, 1);
        assert!(metrics.account_reads.node_visits >= 1);
        assert!(metrics.storage_reads.node_visits >= 1);
        assert!(metrics.witness_hydration.hashed_rlp_nodes >= 2);
        assert_eq!(metrics.state_materializations.operations, 1);
        assert_eq!(metrics.storage_materializations.operations, 1);
    }

    fn test_signed_tx(chain_id: u64, nonce: u64, signature: Signature) -> TransactionSigned {
        TxEip1559 {
            chain_id,
            nonce,
            gas_limit: 21_000,
            max_fee_per_gas: 25_000_000,
            max_priority_fee_per_gas: 0,
            to: TxKind::Call(Address::with_last_byte(0x22)),
            value: U256::ZERO,
            access_list: Default::default(),
            input: Bytes::new(),
        }
        .into_signed(signature)
        .into()
    }

    fn test_blob_tx(chain_id: u64) -> TransactionSigned {
        TxEip4844 {
            chain_id,
            gas_limit: 21_000,
            max_fee_per_gas: 25_000_000,
            max_fee_per_blob_gas: 1,
            to: Address::with_last_byte(0x22),
            blob_versioned_hashes: vec![alloy_primitives::B256::from([1; 32])],
            ..Default::default()
        }
        .into_signed(Signature::test_signature())
        .into()
    }

    fn golden_touch_address() -> Address {
        alloy_primitives::address!("0000777735367b36bc9b61c50022d9d0700db4ec")
    }

    fn shasta_extra_data() -> Bytes {
        Bytes::from_static(&[75, 0, 0, 0, 0, 0x4c, 0x81])
    }

    fn test_anchor_tx(chain_id: u64, nonce: u64) -> TransactionSigned {
        let tx = unsigned_anchor_template(chain_id, nonce);
        let signature = Signature::new(
            U256::from_be_slice(&alloy_primitives::hex!(
                "0b239248ff190a19e937981fb33a2ce56c9c36f8c93850f3c8f4f2bbdce4840f"
            )),
            U256::from_be_slice(&alloy_primitives::hex!(
                "44121bf189bb91092d784e6966e06e347849a28b76b84cce76fe5bbb08532a46"
            )),
            true,
        );
        tx.into_signed(signature).into()
    }

    fn unsigned_anchor_template(chain_id: u64, nonce: u64) -> TxEip1559 {
        TxEip1559 {
            chain_id,
            nonce,
            gas_limit: ANCHOR_V3_V4_GAS_LIMIT,
            max_fee_per_gas: 25_000_000,
            max_priority_fee_per_gas: 0,
            to: TxKind::Call(Address::with_last_byte(0x22)),
            value: U256::ZERO,
            access_list: Default::default(),
            input: Bytes::copy_from_slice(ANCHOR_V4_SELECTOR),
        }
    }

    #[test]
    fn build_derived_block_sets_header_body_roots() {
        let chain_spec = TAIKO_DEVNET.clone();
        let parent_header =
            SealedHeader::seal_slow(shanghai_header(0, 100, alloy_primitives::B256::ZERO));
        let tx = test_signed_tx(
            chain_spec.inner.chain().id(),
            0,
            Signature::test_signature(),
        );

        let derived_block = build_derived_block(
            &parent_header,
            tx.clone()
                .try_into_recovered()
                .expect("test transaction should recover"),
            vec![tx],
            TaikoNextBlockEnvAttributes {
                timestamp: 101,
                suggested_fee_recipient: Address::ZERO,
                prev_randao: alloy_primitives::B256::ZERO,
                gas_limit: 30_000_000,
                extra_data: shasta_extra_data(),
                base_fee_per_gas: 25_000_000,
                parent_beacon_block_root: None,
            },
        );

        let body = derived_block.body();
        assert_eq!(
            derived_block.header().transactions_root,
            proofs::calculate_transaction_root(body.transactions.as_slice())
        );
        assert_eq!(
            derived_block.header().ommers_hash,
            body.calculate_ommers_root()
        );
        assert_eq!(
            derived_block.header().withdrawals_root,
            body.calculate_withdrawals_root()
        );
    }

    #[test]
    fn build_derived_block_skips_blob_candidates_without_dropping_allowed_transactions() {
        let chain_id = TAIKO_DEVNET.inner.chain().id();
        let anchor = test_signed_tx(chain_id, 0, Signature::test_signature());
        let first = test_signed_tx(chain_id, 1, Signature::test_signature());
        let last = test_signed_tx(chain_id, 2, Signature::test_signature());
        let blob = test_blob_tx(chain_id);
        assert!(
            blob.recover_signer().is_ok(),
            "the blob candidate must be recoverable"
        );
        let parent_header =
            SealedHeader::seal_slow(shanghai_header(0, 100, alloy_primitives::B256::ZERO));
        let derived_block = build_derived_block(
            &parent_header,
            anchor
                .clone()
                .try_into_recovered()
                .expect("anchor recovers"),
            vec![first.clone(), blob, last.clone()],
            TaikoNextBlockEnvAttributes {
                timestamp: 101,
                suggested_fee_recipient: Address::ZERO,
                prev_randao: alloy_primitives::B256::ZERO,
                gas_limit: 30_000_000,
                extra_data: shasta_extra_data(),
                base_fee_per_gas: 25_000_000,
                parent_beacon_block_root: None,
            },
        );

        assert_eq!(derived_block.body().transactions, vec![anchor, first, last]);
        assert_eq!(derived_block.senders().len(), 3);
        assert_eq!(
            derived_block.header().transactions_root,
            proofs::calculate_transaction_root(&derived_block.body().transactions),
        );
    }

    #[test]
    fn unzen_only_block_validation_rejects_before_witness_processing() {
        let chain_spec = TAIKO_MAINNET.clone();
        let config = TaikoEvmConfig::new(chain_spec.clone());
        let mut header = shanghai_header(1, 1_786_021_199, alloy_primitives::B256::ZERO);
        header.parent_beacon_block_root = None;
        let error = validate_block(
            Block {
                header,
                body: empty_shanghai_body(),
            },
            &ExecutionWitness::default(),
            &chain_spec,
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                StatelessValidationError::Custom("only Unzen and later blocks are supported")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn unzen_only_reconstruction_rejects_before_witness_processing() {
        let chain_spec = TAIKO_MAINNET.clone();
        let config = TaikoEvmConfig::new(chain_spec.clone());
        let tx = test_signed_tx(
            chain_spec.inner.chain().id(),
            0,
            Signature::test_signature(),
        );
        let error = reconstruct_block_from_transactions_with_witness_resources(
            tx.try_into_recovered().unwrap(),
            Vec::new(),
            TaikoNextBlockEnvAttributes {
                timestamp: 1_786_021_199,
                suggested_fee_recipient: Address::ZERO,
                prev_randao: alloy_primitives::B256::ZERO,
                gas_limit: 30_000_000,
                extra_data: shasta_extra_data(),
                base_fee_per_gas: 25_000_000,
                parent_beacon_block_root: None,
            },
            &ExecutionWitness::default(),
            &[],
            &[],
            &chain_spec,
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                StatelessValidationError::Custom("only Unzen and later blocks are supported")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn unzen_only_stateless_entrypoints_accept_activation_before_requiring_witnesses() {
        let chain_spec = TAIKO_MAINNET.clone();
        let config = TaikoEvmConfig::new(chain_spec.clone());
        let error = validate_block(
            Block {
                header: shanghai_header(1, 1_786_021_200, alloy_primitives::B256::ZERO),
                body: empty_shanghai_body(),
            },
            &ExecutionWitness::default(),
            &chain_spec,
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(error, StatelessValidationError::MissingAncestorHeader),
            "{error:?}"
        );

        let tx = test_signed_tx(
            chain_spec.inner.chain().id(),
            0,
            Signature::test_signature(),
        );
        let error = reconstruct_block_from_transactions_with_witness_resources(
            tx.try_into_recovered().unwrap(),
            Vec::new(),
            TaikoNextBlockEnvAttributes {
                timestamp: 1_786_021_200,
                suggested_fee_recipient: Address::ZERO,
                prev_randao: alloy_primitives::B256::ZERO,
                gas_limit: 30_000_000,
                extra_data: shasta_extra_data(),
                base_fee_per_gas: 25_000_000,
                parent_beacon_block_root: Some(alloy_primitives::B256::ZERO),
            },
            &ExecutionWitness::default(),
            &[],
            &[],
            &chain_spec,
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(error, StatelessValidationError::MissingAncestorHeader),
            "{error:?}"
        );
    }

    #[test]
    fn reconstruct_block_rejects_nonzero_parent_beacon_block_root() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());
        let tx = test_signed_tx(
            chain_spec.inner.chain().id(),
            0,
            Signature::test_signature(),
        );
        let parent_beacon_block_root = alloy_primitives::B256::repeat_byte(0x42);

        let result = reconstruct_block_from_transactions_with_witness_resources(
            tx.try_into_recovered()
                .expect("test transaction should recover"),
            Vec::new(),
            TaikoNextBlockEnvAttributes {
                timestamp: 101,
                suggested_fee_recipient: Address::ZERO,
                prev_randao: alloy_primitives::B256::ZERO,
                gas_limit: 30_000_000,
                extra_data: shasta_extra_data(),
                base_fee_per_gas: 25_000_000,
                parent_beacon_block_root: Some(parent_beacon_block_root),
            },
            &ExecutionWitness::default(),
            &[],
            &[],
            &chain_spec,
            &evm_config,
        );

        assert!(matches!(
            result,
            Err(StatelessValidationError::Custom(
                "non-zero parent_beacon_block_root is unsupported on Taiko"
            ))
        ));
    }

    #[test]
    fn validate_block_rejects_nonzero_parent_beacon_block_root_before_witness_processing() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());
        let mut header = shanghai_header(1, 101, alloy_primitives::B256::ZERO);
        header.parent_beacon_block_root = Some(alloy_primitives::B256::repeat_byte(0x42));

        let result = validate_block(
            Block {
                header,
                body: empty_shanghai_body(),
            },
            &ExecutionWitness::default(),
            &chain_spec,
            &evm_config,
        );

        assert!(matches!(
            result,
            Err(StatelessValidationError::Custom(
                "non-zero parent_beacon_block_root is unsupported on Taiko"
            ))
        ));
    }

    #[test]
    fn validate_block_requires_unzen_zero_parent_beacon_block_root_before_witness_processing() {
        let devnet_config = TaikoEvmConfig::new(TAIKO_DEVNET.clone());
        let mut unzen_header = shanghai_header(1, 101, alloy_primitives::B256::ZERO);
        unzen_header.parent_beacon_block_root = None;
        let missing_unzen_root = validate_block(
            Block {
                header: unzen_header,
                body: empty_shanghai_body(),
            },
            &ExecutionWitness::default(),
            &TAIKO_DEVNET,
            &devnet_config,
        );
        assert!(matches!(
            missing_unzen_root,
            Err(StatelessValidationError::Custom(
                "parent_beacon_block_root does not match the active Taiko fork"
            ))
        ));
    }

    #[test]
    fn shasta_equal_timestamp_must_fail_consensus() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());

        let parent_header = shanghai_header(0, 100, alloy_primitives::B256::ZERO);
        let parent_hash = parent_header.hash_slow();

        let header = shanghai_header(1, 100, parent_hash);
        let body = empty_shanghai_body();
        let block = Block { header, body };

        let witness = ExecutionWitness {
            headers: vec![WitnessHeader::from_header(parent_header.clone())],
            ..Default::default()
        };

        let result = validate_block(block, &witness, &chain_spec, &evm_config);

        // Shasta requires timestamps to strictly increase.
        assert!(matches!(
            result,
            Err(StatelessValidationError::ConsensusValidationFailed(_))
        ));
    }

    #[test]
    fn rejects_mismatched_transaction_root() -> Result<(), Box<dyn std::error::Error>> {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());

        let parent_header = shanghai_header(0, 100, alloy_primitives::B256::ZERO);
        let parent_hash = parent_header.hash_slow();

        let header = Header {
            transactions_root: alloy_primitives::B256::ZERO,
            base_fee_per_gas: Some(25_000_000),
            blob_gas_used: Some(0),
            excess_blob_gas: Some(0),
            requests_hash: Some(alloy_eips::eip7685::EMPTY_REQUESTS_HASH),
            ..shanghai_header(1, 200, parent_hash)
        };

        let body = empty_shanghai_body();
        let block = Block { header, body };

        let witness = ExecutionWitness {
            headers: vec![WitnessHeader::from_header(parent_header.clone())],
            ..Default::default()
        };

        let result = validate_block(block, &witness, &chain_spec, &evm_config);

        match result {
            Err(StatelessValidationError::ConsensusValidationFailed(
                ConsensusError::BodyTransactionRootDiff(_),
            )) => Ok(()),
            other => Err(format!("unexpected result: {other:?}").into()),
        }
    }

    #[test]
    fn rejects_compact_ancestor_headers() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());

        let parent_header = shanghai_header(0, 100, alloy_primitives::B256::ZERO);
        let parent_hash = parent_header.hash_slow();

        let header = shanghai_header(1, 200, parent_hash);
        let body = empty_shanghai_body();
        let block = Block { header, body };

        let witness = ExecutionWitness {
            headers: vec![WitnessHeader::from_header(parent_header).into_compact()],
            ..Default::default()
        };

        let result = validate_block(block, &witness, &chain_spec, &evm_config);

        assert!(matches!(
            result,
            Err(StatelessValidationError::CompactAncestorHeaderUnsupported)
        ));
    }

    #[test]
    fn reconstruct_block_skips_invalid_nonce_transaction() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());
        let candidate_tx: TransactionSigned = TxEip1559 {
            chain_id: chain_spec.inner.chain().id(),
            nonce: 2,
            gas_limit: 21_000,
            max_fee_per_gas: 25_000_000,
            max_priority_fee_per_gas: 0,
            to: TxKind::Call(Address::with_last_byte(0x22)),
            value: U256::ZERO,
            access_list: Default::default(),
            input: Bytes::new(),
        }
        .into_signed(Signature::test_signature())
        .into();
        let signer = candidate_tx
            .recover_signer()
            .expect("test signature should recover");
        let anchor_signer = golden_touch_address();
        let anchor_tx = Recovered::new_unchecked(
            test_anchor_tx(chain_spec.inner.chain().id(), 0),
            anchor_signer,
        );

        let mut trie = Trie::default();
        for signer in [anchor_signer, signer] {
            trie.insert(
                keccak256(signer),
                alloy_rlp::encode(TrieAccount {
                    nonce: 0,
                    balance: U256::from(1_000_000_000_000_000u64),
                    storage_root: EMPTY_ROOT_HASH,
                    code_hash: KECCAK_EMPTY,
                }),
            );
        }

        let parent_header = Header {
            number: 0,
            timestamp: 100,
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(25_000_000),
            state_root: trie.hash_slow(),
            ..Default::default()
        };
        let witness = witness_from_state_nodes(trie.rlp_nodes(), parent_header.state_root);

        let outcome = reconstruct_block_from_transactions_with_witness_resources(
            anchor_tx,
            vec![candidate_tx],
            TaikoNextBlockEnvAttributes {
                timestamp: 101,
                suggested_fee_recipient: Address::ZERO,
                prev_randao: alloy_primitives::B256::ZERO,
                gas_limit: 30_000_000,
                extra_data: shasta_extra_data(),
                base_fee_per_gas: 25_000_000,
                parent_beacon_block_root: None,
            },
            &witness,
            &witness.headers,
            &[],
            &chain_spec,
            &evm_config,
        )
        .expect("reconstruction should succeed while skipping invalid nonce tx");

        assert_eq!(outcome.filtered_block.body().transactions().count(), 1);
    }

    #[test]
    fn reconstruct_block_skips_blob_non_anchor_transaction() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());
        let chain_id = chain_spec.inner.chain().id();
        let signer = PrivateKeySigner::from_bytes(&keccak256(b"raiko2:blob-filter-test-only"))
            .expect("public deterministic test signer");
        let recipient = Address::with_last_byte(0x44);
        let allowed = |nonce, value| {
            let tx = TxEip1559 {
                chain_id,
                nonce,
                gas_limit: 21_000,
                max_fee_per_gas: 25_000_000,
                to: TxKind::Call(recipient),
                value: U256::from(value),
                ..Default::default()
            };
            let signature: Signature = signer
                .credential()
                .sign_prehash_recoverable(tx.signature_hash().as_slice())
                .expect("sign allowed test transaction")
                .into();
            TransactionSigned::from(tx.into_signed(signature))
        };
        let first = allowed(0, 17_u64);
        let last = allowed(1, 23_u64);
        let blob = TxEip4844 {
            chain_id,
            nonce: 1,
            gas_limit: 21_000,
            max_fee_per_gas: 25_000_000,
            max_fee_per_blob_gas: 1,
            to: recipient,
            value: U256::from(99),
            blob_versioned_hashes: vec![alloy_primitives::B256::from([1; 32])],
            ..Default::default()
        };
        let signature: Signature = signer
            .credential()
            .sign_prehash_recoverable(blob.signature_hash().as_slice())
            .expect("sign blob test transaction")
            .into();
        let blob = TransactionSigned::from(blob.into_signed(signature));
        for tx in [&first, &blob, &last] {
            assert_eq!(
                tx.recover_signer().expect("recover test signer"),
                signer.address()
            );
        }
        let anchor_signer = golden_touch_address();
        let anchor_tx = Recovered::new_unchecked(
            test_anchor_tx(chain_spec.inner.chain().id(), 0),
            anchor_signer,
        );
        let mut trie = Trie::default();
        // Both allowed transfers share the funded blob sender. Executing the skipped candidate
        // would consume nonce 1 and change balances, preventing the final allowed transfer.
        for address in [anchor_signer, signer.address(), recipient] {
            trie.insert(
                keccak256(address),
                alloy_rlp::encode(TrieAccount {
                    nonce: 0,
                    balance: U256::from(1_000_000_000_000_000u64),
                    storage_root: EMPTY_ROOT_HASH,
                    code_hash: KECCAK_EMPTY,
                }),
            );
        }
        let parent_header = Header {
            number: 0,
            timestamp: 100,
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(25_000_000),
            state_root: trie.hash_slow(),
            ..Default::default()
        };
        let witness = witness_from_state_nodes(trie.rlp_nodes(), parent_header.state_root);
        let reconstruct = |transactions| {
            reconstruct_block_from_transactions_with_witness_resources(
                anchor_tx.clone(),
                transactions,
                TaikoNextBlockEnvAttributes {
                    timestamp: 101,
                    suggested_fee_recipient: Address::ZERO,
                    prev_randao: alloy_primitives::B256::ZERO,
                    gas_limit: 30_000_000,
                    extra_data: shasta_extra_data(),
                    base_fee_per_gas: 25_000_000,
                    parent_beacon_block_root: None,
                },
                &witness,
                &witness.headers,
                &[],
                &chain_spec,
                &evm_config,
            )
            .expect("reconstruct transfers without executing blob candidates")
        };
        let expected = reconstruct(vec![first.clone(), last.clone()]);
        let actual = reconstruct(vec![first.clone(), blob, last.clone()]);

        assert_eq!(
            actual.filtered_block.body().transactions,
            vec![anchor_tx.into_inner(), first, last]
        );
        assert_eq!(actual.execution_result.receipts.len(), 3);
        assert_eq!(
            actual.execution_result.receipts,
            expected.execution_result.receipts
        );
        assert_eq!(
            actual.filtered_block.header().state_root,
            expected.filtered_block.header().state_root
        );
        assert_eq!(actual.filtered_block.hash(), expected.filtered_block.hash());
    }

    #[test]
    fn reconstruct_block_skips_unrecoverable_non_anchor_transaction() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());
        let chain_id = chain_spec.inner.chain().id();
        let anchor_inner = test_anchor_tx(chain_id, 0);
        let anchor_signer = golden_touch_address();
        let anchor_tx = Recovered::new_unchecked(anchor_inner, anchor_signer);
        let invalid_signature_tx =
            test_signed_tx(chain_id, 0, Signature::new(U256::ZERO, U256::ZERO, false));
        assert!(
            invalid_signature_tx.recover_signer().is_err(),
            "fixture transaction must fail signer recovery"
        );

        let mut trie = Trie::default();
        for signer in [anchor_signer, Address::ZERO] {
            trie.insert(
                keccak256(signer),
                alloy_rlp::encode(TrieAccount {
                    nonce: 0,
                    balance: U256::from(1_000_000_000_000_000u64),
                    storage_root: EMPTY_ROOT_HASH,
                    code_hash: KECCAK_EMPTY,
                }),
            );
        }

        let parent_header = Header {
            number: 0,
            timestamp: 100,
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(25_000_000),
            state_root: trie.hash_slow(),
            ..Default::default()
        };
        let witness = witness_from_state_nodes(trie.rlp_nodes(), parent_header.state_root);
        let block_env = || TaikoNextBlockEnvAttributes {
            timestamp: 101,
            suggested_fee_recipient: Address::ZERO,
            prev_randao: alloy_primitives::B256::ZERO,
            gas_limit: 30_000_000,
            extra_data: shasta_extra_data(),
            base_fee_per_gas: 25_000_000,
            parent_beacon_block_root: None,
        };

        let derived_block = build_derived_block(
            &SealedHeader::seal_slow(parent_header.clone()),
            anchor_tx.clone(),
            vec![invalid_signature_tx.clone()],
            block_env(),
        );
        assert_eq!(derived_block.body().transactions().count(), 1);

        let outcome = reconstruct_block_from_transactions_with_witness_resources(
            anchor_tx,
            vec![invalid_signature_tx],
            block_env(),
            &witness,
            &witness.headers,
            &[],
            &chain_spec,
            &evm_config,
        )
        .expect("reconstruction should succeed while skipping unrecoverable tx");

        assert_eq!(outcome.filtered_block.body().transactions().count(), 1);
    }

    #[test]
    fn reconstruct_block_rejects_non_golden_touch_anchor_signer() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());
        let chain_id = chain_spec.inner.chain().id();
        let anchor_inner: TransactionSigned = unsigned_anchor_template(chain_id, 0)
            .into_signed(Signature::test_signature())
            .into();
        let anchor_signer = anchor_inner
            .recover_signer()
            .expect("bad anchor signer should recover");
        assert_ne!(anchor_signer, golden_touch_address());
        let anchor_tx = Recovered::new_unchecked(anchor_inner, anchor_signer);

        let mut trie = Trie::default();
        trie.insert(
            keccak256(anchor_signer),
            alloy_rlp::encode(TrieAccount {
                nonce: 0,
                balance: U256::from(1_000_000_000_000_000u64),
                storage_root: EMPTY_ROOT_HASH,
                code_hash: KECCAK_EMPTY,
            }),
        );
        let parent_header = Header {
            number: 0,
            timestamp: 100,
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(25_000_000),
            state_root: trie.hash_slow(),
            ..Default::default()
        };
        let witness = witness_from_state_nodes(trie.rlp_nodes(), parent_header.state_root);

        let result = reconstruct_block_from_transactions_with_witness_resources(
            anchor_tx,
            Vec::new(),
            TaikoNextBlockEnvAttributes {
                timestamp: 101,
                suggested_fee_recipient: Address::ZERO,
                prev_randao: alloy_primitives::B256::ZERO,
                gas_limit: 30_000_000,
                extra_data: shasta_extra_data(),
                base_fee_per_gas: 25_000_000,
                parent_beacon_block_root: None,
            },
            &witness,
            &witness.headers,
            &[],
            &chain_spec,
            &evm_config,
        );

        assert!(matches!(
            result,
            Err(StatelessValidationError::ConsensusValidationFailed(_))
        ));
    }

    #[test]
    fn shasta_non_genesis_parent_requires_grandparent_header() {
        let chain_spec = TAIKO_DEVNET.clone();
        let evm_config = TaikoEvmConfig::new(chain_spec.clone());
        let grandparent_header = shanghai_header(0, 88, alloy_primitives::B256::ZERO);
        let parent_header = shanghai_header(1, 100, grandparent_header.hash_slow());
        let header = shanghai_header(2, 112, parent_header.hash_slow());
        let block = Block {
            header,
            body: empty_shanghai_body(),
        };
        let witness = ExecutionWitness {
            headers: vec![WitnessHeader::from_header(parent_header)],
            ..Default::default()
        };

        let result = validate_block(block, &witness, &chain_spec, &evm_config);

        assert!(matches!(
            result,
            Err(StatelessValidationError::MissingAncestorHeader)
        ));
    }

    #[test]
    fn ensure_anchor_receipt_success_rejects_missing_and_reverted_receipts() {
        use reth_ethereum_primitives::Receipt;

        assert!(matches!(
            ensure_anchor_receipt_success(&[]),
            Err(StatelessValidationError::StatelessExecutionFailed(msg))
                if msg.contains("missing anchor transaction receipt")
        ));

        let reverted = Receipt {
            tx_type: Default::default(),
            cumulative_gas_used: 21_000,
            logs: vec![],
            success: false,
        };
        assert!(matches!(
            ensure_anchor_receipt_success(&[reverted]),
            Err(StatelessValidationError::StatelessExecutionFailed(msg))
                if msg.contains("did not succeed")
        ));

        let ok = Receipt {
            tx_type: Default::default(),
            cumulative_gas_used: 21_000,
            logs: vec![],
            success: true,
        };
        assert!(ensure_anchor_receipt_success(&[ok]).is_ok());
    }
}

#[cfg(test)]
#[path = "validation/etna_tests.rs"]
mod etna_tests;
