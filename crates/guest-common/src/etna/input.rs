//! Owned native adapters; caller authentication and proof framing remain separate.

use super::{
    consensus::{verify_consensus, ConsensusBlocks},
    verify_blob_range_statement_execution, ConsensusParameters, ConsensusWitness,
    EtnaExecutionWitnesses, L1CommitteeWitness, ParentConsensusWitness,
};
use alethia_reth_block::config::TaikoEvmConfig;
use alloy_primitives::B256;
use anyhow::{ensure, Context, Result};
use etna_core::{comet::validators::Validators, l1_header::L1HeaderView, params::MAX_SET_MEMBERS};
use raiko2_primitives::ExecutionWitness;
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::{
    input::{ConsensusRangeInput, RangeInput},
    l1_history::{L1HistoryLimits, L1HistoryProof},
    projection::EncodedTransaction,
    range::{ExecutionTransactions, RangeBlock, RangeProjectionContext},
};
use raiko2_stateless::RangeState;

/// Borrows an owned request into the existing DA, L1 ancestry, range and strict EVM component.
///
/// This lower-level component preserves the obligations documented by
/// [`verify_blob_range_statement_execution`]. Use [`verify_range_input_consensus`] to include
/// state-derived committees, exact original native bodies, required QCs and miss bitmaps.
/// Neither entry authenticates caller policy merely because it was deserialized.
///
/// # Errors
/// Returns an error for caller budgets, malformed/noncanonical transactions or a component failure.
pub fn verify_range_input_execution(
    input: &RangeInput,
    source: &InputDataSource,
    context: &RangeProjectionContext,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    limits: L1HistoryLimits,
    config: &TaikoEvmConfig,
) -> Result<B256> {
    validate_range_counts(input, context, execution_witnesses.blocks.len())?;
    for block in &input.blocks {
        // Nonempty entries let the byte limit bound the number of borrowed spans too.
        let mut remaining = context.max_envelope_bytes;
        for tx in &block.execution_transactions {
            ensure!(!tx.is_empty(), "empty Etna transaction");
            remaining = remaining
                .checked_sub(tx.len())
                .context("Etna owned transactions exceed the trusted envelope limit")?;
        }
    }
    with_borrowed_range(input, limits, |blocks, proof| {
        verify_blob_range_statement_execution(
            source,
            blocks,
            context,
            &input.statement.as_statement(),
            &input.parent_execution_header,
            proof,
            execution_witnesses,
            config,
        )
    })
}

/// Borrows owned inputs into the actual state-authenticated native consensus composer.
///
/// `input` holds only untrusted original bytes, keys and existing state-proof resources. The
/// caller separately authenticates the deployment/range/checkpoint/reference context, selects
/// execution configuration and supplies decode/history budgets and remaining acceptance policy.
/// All cryptographic storage-root, signer, body, LastCommit and QC checks are performed by
/// [`super::verify_blob_range_statement_consensus`]; this adapter never accepts staking words or a
/// host-approved schedule as authority. Existing block witnesses/shared nodes are reused directly.
///
/// Encoded bytes must be capped before deserialization. Count and per-native-object byte budgets
/// are checked before decoded view allocation. Canonical native and EIP2718 decoding rejects
/// malformed or normalized encodings. No vote collection, acquisition, signer, or retry is added.
/// The returned digest remains a native component result with the composer's documented limits.
///
/// # Errors
/// Returns an error for malformed/canonicality/count/budget violations, invalid parent set
/// metadata, or any failure in the existing state-authenticated native consensus composer.
pub fn verify_range_input_consensus(
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    context: &RangeProjectionContext,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    limits: L1HistoryLimits,
    config: &TaikoEvmConfig,
    parameters: &ConsensusParameters,
) -> Result<B256> {
    verify_owned_consensus::<false>(
        &mut execution_witnesses.range_state(&input.range.parent_execution_header)?,
        input,
        source,
        context,
        execution_witnesses,
        limits,
        config,
        parameters,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_owned_consensus<const VERIFY_EMBEDDED_COMMITS: bool>(
    state: &mut RangeState,
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    context: &RangeProjectionContext,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    limits: L1HistoryLimits,
    config: &TaikoEvmConfig,
    parameters: &ConsensusParameters,
) -> Result<B256> {
    validate_range_counts(&input.range, context, execution_witnesses.blocks.len())?;
    let consensus = &input.consensus;
    ensure!(
        consensus.original_blocks.len() == input.range.blocks.len(),
        "Etna owned original block count mismatch"
    );
    ensure!(
        consensus.required_commits.len() <= input.range.blocks.len(),
        "Etna owned standalone commit count exceeds range"
    );
    ensure!(
        consensus.anchors.len() <= input.range.blocks.len().saturating_add(1),
        "Etna owned committee anchor count exceeds range"
    );
    ensure!(
        consensus
            .anchors
            .windows(2)
            .all(|pair| pair[0].anchor_number < pair[1].anchor_number),
        "Etna owned committee anchors are not strictly increasing"
    );
    ensure!(
        consensus.parent.is_some() == (context.parent_height > context.origin_height),
        "Etna owned parent consensus bootstrap presence mismatch"
    );
    // Bound native inputs before allocating views. The composer canonically decodes
    // both bodies and standalone commits before starting EVM replay.
    ensure!(
        consensus
            .original_blocks
            .iter()
            .all(|raw| !raw.is_empty() && raw.len() <= parameters.max_block_bytes),
        "Etna owned original block exceeds trusted byte limit"
    );
    ensure!(
        consensus
            .required_commits
            .iter()
            .all(|raw| !raw.is_empty() && raw.len() <= parameters.max_commit_bytes),
        "Etna owned commit exceeds trusted byte limit"
    );
    let parent_sets = consensus
        .parent
        .as_ref()
        .map(|parent| -> Result<_> {
            ensure!(
                (1..=MAX_SET_MEMBERS).contains(&parent.active.len())
                    && (1..=MAX_SET_MEMBERS).contains(&parent.next.len()),
                "Etna owned parent validator count exceeds protocol bounds"
            );
            L1HeaderView::from_raw(&parent.anchor_header)
                .context("invalid owned Etna parent anchor header")?;
            Ok((
                Validators::from_members(&parent.active)?,
                Validators::from_members(&parent.next)?,
            ))
        })
        .transpose()?;
    let parent =
        consensus
            .parent
            .as_ref()
            .zip(parent_sets.as_ref())
            .map(|(parent, (active, next))| ParentConsensusWitness {
                header: &parent.header,
                active,
                next,
                anchor_header: &parent.anchor_header,
            });
    let anchors: Vec<_> = consensus
        .anchors
        .iter()
        .map(|anchor| L1CommitteeWitness {
            anchor_number: anchor.anchor_number,
            witness: &anchor.witness,
            fallback_keys: &anchor.fallback_keys,
        })
        .collect();
    let witness = ConsensusWitness {
        original_blocks: &consensus.original_blocks,
        required_commits: &consensus.required_commits,
        origin_fallback_keys: &consensus.origin_fallback_keys,
        reference_state: &consensus.reference_state,
        anchors: &anchors,
        parent,
    };
    input.range.l1_history.with_proof(limits, |proof| {
        verify_consensus::<_, VERIFY_EMBEDDED_COMMITS>(
            state,
            source,
            ConsensusBlocks::<EncodedTransaction<'_>>::Headers(&input.range.blocks),
            context,
            &input.range.statement.as_statement(),
            &input.range.parent_execution_header,
            proof,
            execution_witnesses,
            config,
            parameters,
            witness,
        )
    })?
}

fn validate_range_counts<B>(
    input: &RangeInput<B>,
    context: &RangeProjectionContext,
    witnesses: usize,
) -> Result<()> {
    ensure!(
        input.blocks.len() <= context.max_blocks,
        "Etna owned range exceeds the trusted block limit"
    );
    let expected = context
        .last_height
        .checked_sub(context.parent_height)
        .filter(|count| *count != 0)
        .context("invalid Etna owned range endpoints")?;
    ensure!(
        u64::try_from(input.blocks.len()).ok() == Some(expected),
        "Etna owned range block count mismatch"
    );
    ensure!(
        witnesses == input.blocks.len(),
        "Etna owned range execution witness count mismatch"
    );
    Ok(())
}

fn with_borrowed_range<T>(
    input: &RangeInput,
    limits: L1HistoryLimits,
    callback: impl for<'a, 'b> FnOnce(
        &[RangeBlock<'a, EncodedTransaction<'a>>],
        L1HistoryProof<'b>,
    ) -> Result<T>,
) -> Result<T> {
    input.l1_history.with_proof(limits, |proof| {
        // Match each supplied byte string directly. Replay decodes and checks
        // canonicality once, from the DA-bound original, one block at a time.
        let transactions: Vec<Vec<_>> = input
            .blocks
            .iter()
            .map(|block| {
                block
                    .execution_transactions
                    .iter()
                    .map(|tx| EncodedTransaction(tx))
                    .collect()
            })
            .collect();
        let blocks: Vec<_> = input
            .blocks
            .iter()
            .zip(&transactions)
            .map(|(block, execution_transactions)| RangeBlock {
                comet_header: &block.comet_header,
                comet_transactions: &block.comet_transactions,
                execution_header: &block.execution_header,
                execution_transactions: ExecutionTransactions::Supplied(execution_transactions),
            })
            .collect();
        callback(&blocks, proof)
    })?
}
