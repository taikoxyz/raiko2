//! Assemble the existing Etna SGX packet from a caller's compact conditional job.

use std::io::{self, Write};

use alloy_primitives::Address;
use raiko2_guest_common::etna::{
    EtnaAcceptancePolicy, EtnaBlockExecutionWitness, etna_devnet_config,
    verify_range_input_acceptance,
};
use raiko2_pipeline::forks::etna::{EtnaHostResources, collect_etna_host_resources};
use raiko2_primitives::{RaikoError, RaikoResult};

pub use raiko2_pipeline::forks::etna::EtnaHostSources;

use super::protocol::{
    EtnaHostRequest, RAIKO2_ETNA_MAX_REQUEST_BYTES, RAIKO2_ETNA_REQUEST_SCHEMA,
    Raiko2EtnaExecutionWitness, Raiko2EtnaPayload, Raiko2EtnaRequest,
};

/// Binds the original blobs and fetches guest resources for the exact caller statement.
///
/// The operator provides the sources, acceptance policy and concrete SGX child verifier.
/// The returned packet can be passed to the existing native acceptance and SGX sender.
///
/// # Errors
/// Returns an error for invalid requests, missing or inconsistent resources, and a packet
/// exceeding the existing backend body cap.
pub async fn prepare_etna_request(
    job: &EtnaHostRequest,
    sources: &EtnaHostSources<'_>,
    policy: &EtnaAcceptancePolicy,
    verifier_address: Address,
) -> RaikoResult<Raiko2EtnaRequest> {
    if verifier_address.is_zero() {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna SGX child verifier address must be nonzero".to_owned(),
        ));
    }
    let data_source = job.prepare_data_source(policy.max_blocks)?;
    let EtnaHostResources {
        input,
        witnesses,
        ancestor_headers,
    } = collect_etna_host_resources(
        &job.statement,
        sources,
        policy,
        RAIKO2_ETNA_MAX_REQUEST_BYTES,
    )
    .await?;
    let executions = witnesses
        .into_iter()
        .zip(ancestor_headers)
        .map(|(witness, ancestor_headers)| Raiko2EtnaExecutionWitness {
            witness,
            ancestor_headers,
        })
        .collect();
    let request = Raiko2EtnaRequest {
        schema: RAIKO2_ETNA_REQUEST_SCHEMA.to_owned(),
        payload: Raiko2EtnaPayload {
            input,
            data_source,
            executions,
            shared_state_nodes: Vec::new(),
            staking: policy.chain.staking,
            unsettled_limit: policy.chain.unsettled_limit,
            verifier_address,
            expected_statement_hash: job.expected_statement_hash,
        },
    };
    // Count the actual wire bytes without allocating a second copy of the packet.
    serde_json::to_writer(PacketLimit(RAIKO2_ETNA_MAX_REQUEST_BYTES), &request)
        .map_err(|err| RaikoError::Preflight(format!("Etna backend request encoding: {err}")))?;
    Ok(request)
}

/// Applies the complete native acceptance relation before a host submits the Etna packet.
///
/// # Errors
/// Returns an error for an unsupported profile or any native acceptance or digest mismatch.
pub fn verify_native_etna_request(
    request: &Raiko2EtnaRequest,
    policy: &EtnaAcceptancePolicy,
) -> RaikoResult<()> {
    let invalid = |error: &dyn std::fmt::Display| {
        RaikoError::InvalidRequestConfig(format!("native Etna acceptance failed: {error}"))
    };
    let payload = &request.payload;
    let first = payload
        .input
        .range
        .blocks
        .first()
        .ok_or_else(|| invalid(&"empty range"))?;
    let config = etna_devnet_config(policy.chain.l2_chain_id, first.execution_header.timestamp)
        .map_err(|error| invalid(&error))?;
    let witnesses = payload
        .executions
        .iter()
        .map(|resource| EtnaBlockExecutionWitness {
            witness: &resource.witness,
            ancestor_headers: &resource.ancestor_headers,
        })
        .collect::<Vec<_>>();
    let digest = verify_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        &witnesses,
        &payload.shared_state_nodes,
        &config,
        policy,
    )
    .map_err(|error| invalid(&error))?;
    if digest != payload.expected_statement_hash {
        return Err(invalid(
            &"native digest differs from the immutable caller job",
        ));
    }
    Ok(())
}

/// Native Etna replay needs additional stack for the execution and trie validators.
pub const ETNA_NATIVE_STACK_BYTES: usize = 16 * 1024 * 1024;

struct PacketLimit(usize);

impl Write for PacketLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("Etna request exceeds the 64 MiB body limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
