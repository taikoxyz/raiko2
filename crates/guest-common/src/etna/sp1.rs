//! SP1 range acceptance for the Etna devnets.

use super::{
    context::verify_acceptance,
    etna_devnet_config,
    wire::{Raiko2EtnaPayload, Raiko2EtnaRequest},
    EtnaAcceptancePolicy, EtnaCodeFrames, EtnaExecutionWitnesses,
};
use alloy_primitives::{Address, B256};
use anyhow::{ensure, Context, Result};
use raiko2_protocol_shasta::libhash::hash_public_input;
use raiko2_stateless::RangeState;
#[cfg(not(target_os = "zkvm"))]
use {super::wire::RAIKO2_ETNA_MAX_REQUEST_BYTES, raiko2_primitives::ExecutionWitness};

/// Fixed image budget matching the devnet Inbox maxBatchBlocks recorded in
/// docs/etna-client-handoff.md. L1 independently enforces its current limit.
pub const SP1_ETNA_MAX_BLOCKS: usize = 120;

/// Verify v9 or private aligned SP1 input and return its SP1 child verifier public input.
///
/// The child address is bound into the output. L1 must recompute this value
/// using its own verifier address and the actual landing statement.
///
/// # Errors
/// Rejects malformed requests, unsupported profiles, invalid ranges and
/// statement mismatches before any guest public input is committed.
pub fn verify_sp1_range(bytes: Vec<u8>) -> Result<B256> {
    let (request, aligned) = Raiko2EtnaRequest::decode_sp1(bytes)?;
    let payload = request.payload;
    let mut witnesses = payload.execution_witnesses();
    if aligned {
        witnesses.shared_codes = EtnaCodeFrames::Sp1(&payload.shared_codes);
    }
    let (public_input, _) = verify_payload(&payload, witnesses)?;
    Ok(public_input)
}

/// Verify `request` like the guest and encode the private SP1 input for it.
///
/// The input leaves out the trie nodes that the guest does not read, or that it computes itself in
/// an earlier block. It also leaves out the ancestor headers before the oldest one that a block
/// needs.
///
/// # Errors
/// Fails if the guest would reject the request, or if the packet is too large.
#[cfg(not(target_os = "zkvm"))]
pub fn sp1_range_input(mut request: Raiko2EtnaRequest) -> Result<Vec<u8>> {
    let payload = &request.payload;
    let (_, state) = verify_payload(payload, payload.execution_witnesses())?;
    // An L1 opening with indices reads the pool on its own.
    let consensus = &payload.input.consensus;
    let reads_pool = |witness: &ExecutionWitness| !witness.state_indices.is_empty();
    let l1_reads_pool = reads_pool(&consensus.reference_state)
        || consensus
            .anchors
            .iter()
            .any(|anchor| reads_pool(&anchor.witness));
    let required = (!l1_reads_pool).then(|| state.required_nodes());
    // The base fee of the first block needs the last ancestor.
    let ancestors = &mut request.payload.ancestor_headers;
    let unread = ancestors.partition_point(|header| header.number < state.oldest_block_hash());
    ancestors.drain(..unread.min(ancestors.len().saturating_sub(1)));
    drop(state);
    request.encode_sp1(required, RAIKO2_ETNA_MAX_REQUEST_BYTES)
}

/// The public input, and the state that the range was replayed on.
fn verify_payload(
    payload: &Raiko2EtnaPayload,
    witnesses: EtnaExecutionWitnesses<'_>,
) -> Result<(B256, RangeState)> {
    ensure!(
        !payload.verifier_address.is_zero() && !payload.expected_statement_hash.is_zero(),
        "Etna verifier and statement must be nonzero"
    );
    let range = &payload.input.range;
    let chain_id =
        u64::try_from(range.statement.l2_chain_id).context("Etna L2 chain ID exceeds uint64")?;
    let first = range.blocks.first().context("empty Etna range")?;
    let config = etna_devnet_config(chain_id, first.execution_header.timestamp)?;
    // The relation binds these deployment and configuration words to the
    // landing statement and opens the Inbox configuration under its L1 reference.
    let policy = EtnaAcceptancePolicy::devnet(
        range.statement.l1_chain_id,
        chain_id,
        range.statement.inbox,
        payload.staking,
        payload.unsettled_limit,
        SP1_ETNA_MAX_BLOCKS,
    );
    let (digest, state) = verify_acceptance::<false>(
        &payload.input,
        &payload.data_source,
        witnesses,
        &config,
        &policy,
    )?;
    ensure!(
        digest == payload.expected_statement_hash,
        "Etna verified statement differs from client job identity"
    );
    let public_input = hash_public_input(digest, chain_id, payload.verifier_address, Address::ZERO);
    Ok((public_input, state))
}
