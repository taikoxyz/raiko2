//! Etna v5 witness transport shared by SGX and SP1.

use super::EtnaExecutionWitnesses;
pub use super::Raiko2EtnaExecutionWitness;
use alloy_consensus::Header;
use alloy_primitives::{Address, B256};
use raiko2_primitives::{ExecutionWitness, WitnessStateNode};
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::input::ConsensusRangeInput;
use serde::{Deserialize, Serialize};

/// v5 carries one execution history per range, excluding its authenticated parent.
pub const RAIKO2_ETNA_REQUEST_SCHEMA: &str = "raiko2-etna-request-v5";

/// Maximum serialized request size accepted for Etna proving.
pub const RAIKO2_ETNA_MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raiko2EtnaRequest {
    pub schema: String,
    pub payload: Raiko2EtnaPayload,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raiko2EtnaPayload {
    /// Supplied native blocks, certificates, execution-layer history and L1 state openings.
    pub input: ConsensusRangeInput<ExecutionWitness>,
    /// Existing blob/KZG input type, with the statement's original ordered blobs.
    pub data_source: InputDataSource,
    /// Existing execution resources in exact covered-height order.
    pub executions: Vec<Raiko2EtnaExecutionWitness>,
    /// Contiguous headers immediately before `input.range.parent_execution_header`, oldest first.
    pub ancestor_headers: Vec<Header>,
    pub shared_state_nodes: Vec<WitnessStateNode>,
    /// Configuration preimage, checked against the statement and proven Inbox state.
    pub staking: Address,
    pub unsettled_limit: u64,
    /// Concrete child verifier for this backend, used in its on-chain proof domain.
    pub verifier_address: Address,
    /// Immutable client job identity; compared with the verified landing digest.
    pub expected_statement_hash: B256,
}

impl Raiko2EtnaPayload {
    pub fn execution_witnesses(&self) -> EtnaExecutionWitnesses<'_> {
        EtnaExecutionWitnesses {
            blocks: &self.executions,
            ancestor_headers: &self.ancestor_headers,
            shared_state_nodes: &self.shared_state_nodes,
        }
    }
}
