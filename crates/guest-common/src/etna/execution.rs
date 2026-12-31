//! Native Etna execution composed with the authenticated blob/range projection.

use super::{verify_blob_range_statement_projection, L1AnchorProof};
use alethia_reth_block::config::TaikoEvmConfig;
use alethia_reth_chainspec::hardfork::TaikoHardforks;
use alloy_consensus::Header;
use alloy_eips::eip2718::{Decodable2718, Encodable2718};
use alloy_primitives::{Bytes, B256, U256};
use anyhow::{ensure, Context, Result};
use raiko2_primitives::{ExecutionWitness, WitnessStateNode};
use raiko2_primitives_shasta::ANCESTOR_HEADER_WINDOW_LIMIT;
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::{
    projection::{ExecutionProjection, TransactionInput},
    range::{RangeBlock, RangeProjectionContext},
    statement::LandStatement,
};
use raiko2_stateless::{validate_range_block, BlockHistory, RangeState, WitnessCodePool};
use reth_ethereum_primitives::{Block, BlockBody, TransactionSigned};
use reth_primitives_traits::{SealedBlock, SealedHeader};

/// A single block's execution witness in an Etna range.
#[derive(Clone, Debug)]
#[cfg_attr(
    any(test, feature = "etna-wire"),
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct Raiko2EtnaExecutionWitness {
    /// State and code only. The range supplies the full ancestor history.
    pub witness: ExecutionWitness,
    /// Indices into the range code pool, in this block's original witness order.
    pub code_indices: Vec<u32>,
}

/// The guest derives code hashes and jump destinations from the unpadded bytes
/// in both the raw and aligned SP1 formats.
#[derive(Clone, Copy, Debug)]
pub enum EtnaCodeFrames<'a> {
    /// Raw v9 code bytes.
    Raw(&'a [Bytes]),
    /// Private SP1 frames containing a length, raw code and checked zero padding.
    Sp1(&'a [Bytes]),
}

/// Strict execution resources shared by one projected Etna range.
#[derive(Clone, Copy, Debug)]
pub struct EtnaExecutionWitnesses<'a> {
    /// One state and code witness per covered block, in order, with empty `headers`.
    pub blocks: &'a [Raiko2EtnaExecutionWitness],
    /// Full headers immediately before the authenticated parent, oldest first, at most 255. The
    /// replay fails if a transaction reads the hash of an earlier block in the `BLOCKHASH` window.
    pub ancestor_headers: &'a [Header],
    /// State nodes shared across execution and consensus witnesses.
    pub shared_state_nodes: &'a [WitnessStateNode],
    /// Code frames authenticated by the code hashes read from each block's state.
    pub shared_codes: EtnaCodeFrames<'a>,
}

impl EtnaExecutionWitnesses<'_> {
    /// The state before the first block, with the nodes of the whole range.
    pub(super) fn range_state(&self, parent_execution_header: &Header) -> Result<RangeState> {
        Ok(RangeState::new(
            parent_execution_header.state_root,
            self.blocks.iter().map(|block| &block.witness),
            self.shared_state_nodes,
        )?)
    }
}

/// Authenticates the Etna projection and strictly executes every matched block.
///
/// The EVM config is selected by the trusted caller from the authenticated deployment's chain
/// and fork schedule. Every supplied block must be Etna-active under that schedule. Original
/// transactions are decoded from the DA-bound EIP2718 payloads; signer recovery, body and receipt
/// validation, witness pre-state reads and computed post-state validation use the existing
/// supplied-block stateless path. No candidate filtering or reconstruction is performed.
///
/// The incoming parent must already be authenticated by the caller. Each witness window is bound
/// to that parent or the preceding successfully verified block, including the exact state root.
/// Shared witness nodes do not supply an independent parent root. Cached witness metadata and
/// transaction hashes or senders are not trusted by this entry point.
///
/// This function retains all authority requirements documented by
/// [`verify_blob_range_statement_projection`]: authenticated deployment and L1 reference, Inbox
/// proofs, timing/rules, committee and certificate authority.
/// It binds the committed miss bitmap and lets the EVM consume it; it does
/// not establish its committee/QC semantics. The returned native digest is not an SGX proof or
/// an on-chain landing authorization.
///
/// # Errors
///
/// Returns an error on any projection, DA, L1-history, execution, witness or parent mismatch.
/// No digest is returned until every supplied block has passed strict replay.
#[allow(clippy::too_many_arguments)]
pub fn verify_blob_range_statement_execution(
    source: &InputDataSource,
    blocks: &[RangeBlock<'_, impl TransactionInput>],
    context: &RangeProjectionContext,
    statement: &LandStatement<'_>,
    parent_execution_header: &Header,
    l1_anchor_proof: L1AnchorProof<'_>,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    config: &TaikoEvmConfig,
) -> Result<B256> {
    verify_execution(
        &mut execution_witnesses.range_state(parent_execution_header)?,
        source,
        blocks,
        context,
        statement,
        parent_execution_header,
        l1_anchor_proof,
        execution_witnesses,
        config,
    )
}

/// Also leaves the nodes of all roots before the last block's in `state`.
#[allow(clippy::too_many_arguments)]
pub(super) fn verify_execution(
    state: &mut RangeState,
    source: &InputDataSource,
    blocks: &[RangeBlock<'_, impl TransactionInput>],
    context: &RangeProjectionContext,
    statement: &LandStatement<'_>,
    parent_execution_header: &Header,
    l1_anchor_proof: L1AnchorProof<'_>,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    config: &TaikoEvmConfig,
) -> Result<B256> {
    ensure!(
        U256::from(config.chain_spec().inner.chain().id()) == context.domain.l2_chain_id,
        "Etna execution config chain differs from the authenticated deployment"
    );
    let (projected, digest) = verify_blob_range_statement_projection(
        source,
        blocks,
        context,
        statement,
        parent_execution_header,
        l1_anchor_proof,
    )?;
    replay_projected_blocks(
        state,
        blocks,
        &projected,
        parent_execution_header,
        context.parent_el_hash,
        execution_witnesses,
        config,
    )?;
    Ok(digest)
}

fn decode_committed_transactions(
    projection: &ExecutionProjection<'_>,
) -> Result<Vec<TransactionSigned>> {
    projection
        .transaction_bytes()
        .iter()
        .enumerate()
        .map(|(index, encoded)| {
            let tx = TransactionSigned::decode_2718_exact(encoded)
                .with_context(|| format!("invalid committed Etna transaction {index}"))?;
            ensure!(
                tx.encoded_2718().as_slice() == *encoded,
                "noncanonical committed Etna transaction {index}"
            );
            Ok(tx)
        })
        .collect()
}

fn replay_projected_blocks(
    state: &mut RangeState,
    blocks: &[RangeBlock<'_, impl TransactionInput>],
    projected: &[ExecutionProjection<'_>],
    parent_execution_header: &Header,
    authenticated_parent_hash: B256,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    config: &TaikoEvmConfig,
) -> Result<()> {
    ensure!(
        execution_witnesses.blocks.len() == blocks.len(),
        "Etna execution witness count differs from the complete projected range"
    );
    ensure!(
        projected.len() == blocks.len(),
        "Etna execution projection count mismatch"
    );
    ensure!(
        execution_witnesses
            .blocks
            .iter()
            .all(|block| block.witness.headers.is_empty()),
        "Etna execution witnesses must use only the shared ancestor history"
    );
    ensure!(
        execution_witnesses.ancestor_headers.len() < ANCESTOR_HEADER_WINDOW_LIMIT,
        "too many Etna ancestor headers"
    );
    let mut history = BlockHistory::new(
        SealedHeader::new(parent_execution_header.clone(), authenticated_parent_hash),
        execution_witnesses.ancestor_headers,
    )
    .context("Etna ancestor history must be linked to the authenticated parent")?;

    let (EtnaCodeFrames::Raw(codes) | EtnaCodeFrames::Sp1(codes)) =
        execution_witnesses.shared_codes;
    ensure!(
        codes.is_empty()
            || execution_witnesses
                .blocks
                .iter()
                .all(|b| b.witness.codes.is_empty()),
        "Etna cannot mix pooled and inline execution codes"
    );
    let code_pool = match execution_witnesses.shared_codes {
        EtnaCodeFrames::Raw(raw) => WitnessCodePool::new(raw)?,
        EtnaCodeFrames::Sp1(frames) => WitnessCodePool::from_sp1_frames(frames)?,
    };
    let chain_spec = config.chain_spec();
    for (index, ((block, projection), execution)) in blocks
        .iter()
        .zip(projected)
        .zip(execution_witnesses.blocks)
        .enumerate()
    {
        if index + 1 == blocks.len() {
            state.expect_last_block();
        }
        let header = block.execution_header;
        ensure!(
            chain_spec.is_etna_active(header.timestamp),
            "Etna is not active in the trusted execution schedule at height {}",
            header.number
        );
        let transactions = decode_committed_transactions(projection)?;
        // Etna consensus requires empty withdrawals and no ommers. The exact transaction root,
        // canonical empty body commitments and receipts are checked by the existing verifier.
        let supplied = Block {
            header: header.clone(),
            body: BlockBody {
                transactions,
                ommers: Vec::new(),
                withdrawals: Some(Default::default()),
            },
        };
        // The projection hashed this same header.
        let supplied = SealedBlock::new_unchecked(supplied, projection.execution_hash());
        validate_range_block(
            supplied,
            state,
            &mut history,
            &execution.witness.codes,
            (&code_pool, &execution.code_indices),
            chain_spec,
            config,
        )
        .with_context(|| format!("strict Etna execution failed at height {}", header.number))?;
    }
    Ok(())
}
