//! SP1 range acceptance for the internal Etna devnet.

use super::{
    etna_devnet_config, verify_range_input_acceptance,
    wire::{Raiko2EtnaRequest, RAIKO2_ETNA_MAX_REQUEST_BYTES, RAIKO2_ETNA_REQUEST_SCHEMA},
    EtnaAcceptancePolicy, EtnaBlockExecutionWitness,
};
use alloy_primitives::{Address, B256};
use anyhow::{ensure, Context, Result};
use raiko2_protocol_shasta::libhash::hash_public_input;

/// Fixed image budget matching the devnet Inbox maxBatchBlocks recorded in
/// docs/etna-client-handoff.md. L1 independently enforces its current limit.
pub const SP1_ETNA_MAX_BLOCKS: usize = 120;

/// Verify one v4 request and return its SP1 child verifier public input.
///
/// The child address is bound into the output. L1 must recompute this value
/// using its own verifier address and the actual landing statement.
///
/// # Errors
/// Rejects malformed requests, unsupported profiles, invalid ranges and
/// statement mismatches before any guest public input is committed.
pub fn verify_sp1_range(bytes: &[u8]) -> Result<B256> {
    ensure!(
        bytes.len() <= RAIKO2_ETNA_MAX_REQUEST_BYTES,
        "oversized Etna request"
    );
    let request: Raiko2EtnaRequest =
        serde_json::from_slice(bytes).context("invalid Etna request")?;
    ensure!(
        request.schema == RAIKO2_ETNA_REQUEST_SCHEMA,
        "unsupported Etna request schema"
    );
    let payload = request.payload;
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
        range.statement.inbox,
        payload.staking,
        payload.unsettled_limit,
        SP1_ETNA_MAX_BLOCKS,
    );
    let witnesses = payload
        .executions
        .iter()
        .map(|execution| EtnaBlockExecutionWitness {
            witness: &execution.witness,
            ancestor_headers: &execution.ancestor_headers,
        })
        .collect::<Vec<_>>();
    let digest = verify_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        &witnesses,
        &payload.shared_state_nodes,
        &config,
        &policy,
    )?;
    ensure!(
        digest == payload.expected_statement_hash,
        "Etna verified statement differs from client job identity"
    );
    Ok(hash_public_input(
        digest,
        chain_id,
        payload.verifier_address,
        Address::ZERO,
    ))
}
