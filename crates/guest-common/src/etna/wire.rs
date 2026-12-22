//! Etna v6 witness transport shared by SGX and SP1.

use super::EtnaExecutionWitnesses;
pub use super::Raiko2EtnaExecutionWitness;
use alloy_consensus::Header;
use alloy_primitives::{Address, Bytes, B256};
use raiko2_primitives::{ExecutionWitness, WitnessStateNode};
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::input::ConsensusRangeInput;
use serde::{Deserialize, Serialize};

/// v6 adds a shared bytecode pool and per-block code indices to the range packet.
pub const RAIKO2_ETNA_REQUEST_SCHEMA: &str = "raiko2-etna-request-v6";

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
    /// Execution code bytes in first-use order. Empty for inline witnesses.
    pub shared_codes: Vec<Bytes>,
    /// Configuration preimage, checked against the statement and proven Inbox state.
    pub staking: Address,
    pub unsettled_limit: u64,
    /// Concrete child verifier for this backend, used in its on-chain proof domain.
    pub verifier_address: Address,
    /// Immutable client job identity; compared with the verified landing digest.
    pub expected_statement_hash: B256,
}

impl Raiko2EtnaPayload {
    /// Move inline execution codes into a first-use-ordered pool only when
    /// savings in encoded bytes cover the additional per-block indices.
    ///
    /// # Errors
    /// Refuses to rebind indices or overflow the wire index type.
    pub fn compact_execution_codes(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.shared_codes.is_empty()
                && self.executions.iter().all(|e| e.code_indices.is_empty()),
            "Etna execution codes already indexed"
        );
        if self.executions.len() < 2 {
            return Ok(());
        }
        let mut indices = std::collections::BTreeMap::new();
        let mut pool = Vec::new();
        let mut duplicate_bytes = 0usize;
        let mut count = 0usize;
        for code in self.executions.iter().flat_map(|e| &e.witness.codes) {
            count += 1;
            match indices.entry(code.clone()) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(u32::try_from(pool.len())?);
                    pool.push(code.clone());
                }
                std::collections::btree_map::Entry::Occupied(_) => duplicate_bytes += code.len(),
            }
        }
        // At most ten digits and a comma per index, versus two hex digits per byte.
        if 2 * duplicate_bytes <= 11 * count {
            return Ok(());
        }
        for execution in &mut self.executions {
            execution.code_indices = std::mem::take(&mut execution.witness.codes)
                .iter()
                .map(|code| indices[code])
                .collect();
        }
        self.shared_codes = pool;
        Ok(())
    }

    pub fn execution_witnesses(&self) -> EtnaExecutionWitnesses<'_> {
        EtnaExecutionWitnesses {
            blocks: &self.executions,
            ancestor_headers: &self.ancestor_headers,
            shared_state_nodes: &self.shared_state_nodes,
            shared_codes: &self.shared_codes,
        }
    }
}
