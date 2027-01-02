use alloy_primitives::{B256, keccak256};
use raiko2_pipeline::{PipelineKey, PipelineRoute, PipelineStageResult};
use raiko2_primitives::{L2BlockRange, Proof, ShastaCheckpoint};
use raiko2_prover::sp1_config::{Sp1ConfigOverrides, Sp1SystemConfig};
use raiko2_queue::{ReadyQueueSort, TaskId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProverTaskConfig {
    #[serde(default)]
    pub sp1: Option<Sp1ConfigOverrides>,
    #[serde(default)]
    pub sp1_system: Option<Sp1SystemConfig>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalTaskRequest {
    pub proposal_id: u64,
    pub l2_block_range: Option<L2BlockRange>,
    pub l1_inclusion_block_number: u64,
    pub last_anchor_block_number: u64,
    pub checkpoint: Option<ShastaCheckpoint>,
    pub blob_proof_type: Option<String>,
    pub prover: Option<String>,
    pub graffiti: Option<String>,
    #[serde(default)]
    pub prover_config: ProverTaskConfig,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProposalStage {
    Preflight,
    Validation,
    Encode,
    Prove,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregationTaskRequest {
    pub request_id: String,
    pub proposal_ids: Vec<u64>,
    #[serde(default)]
    pub prover_config: ProverTaskConfig,
}

/// Durable identity of one compact Etna range. The exact caller bytes live in the runtime object store.
#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EtnaTaskRequest {
    pub parent: u64,
    pub last: u64,
    pub reference_number: u64,
    pub reference_hash: B256,
    pub statement_hash: B256,
    pub input_hash: B256,
    pub policy_hash: B256,
}

impl EtnaTaskRequest {
    #[must_use]
    pub fn task_id(&self, pipeline: PipelineKey) -> EngineTaskId {
        EngineTaskId::new(EngineTaskKey::Etna {
            pipeline,
            request: self.clone(),
        })
    }

    #[cfg(feature = "etna-host")]
    #[must_use]
    pub fn matches_job(&self, job: &raiko2_prover::remote_prover::EtnaHostRequest) -> bool {
        let input = &job.statement.input;
        u64::try_from(input.parent_height) == Ok(self.parent)
            && u64::try_from(input.last_height) == Ok(self.last)
            && u64::try_from(input.l1_reference_block_number) == Ok(self.reference_number)
            && job.statement.l1_reference_block_hash == self.reference_hash
            && job.expected_statement_hash == self.statement_hash
    }

    #[must_use]
    pub fn input_ref(&self) -> String {
        let mut identity = [0u8; 64];
        identity[..32].copy_from_slice(self.policy_hash.as_slice());
        identity[32..].copy_from_slice(self.input_hash.as_slice());
        format!(
            "{}{:x}",
            raiko2_pipeline::forks::etna::ETNA_INPUT_REF_PREFIX,
            keccak256(identity)
        )
    }
}

/// A root-owned proving execution submitted as one in-memory queue projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineExecutionPlan {
    /// Canonical proposal requests; proposal nodes are mutually independent.
    pub proposals: Vec<ProposalTaskRequest>,
    /// Optional aggregate task consuming the proposal artifacts.
    pub aggregate: Option<EngineAggregationPlan>,
    pub etna: Option<EtnaTaskRequest>,
}

/// Aggregate node included in an [`EngineExecutionPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineAggregationPlan {
    pub request: AggregationTaskRequest,
    pub inputs: Vec<AggregateProofInput>,
}

/// A proposal proof and the task in the same plan that publishes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregateProofInput {
    pub artifact: ProofArtifactRef,
    pub dependency: Box<EngineTaskId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProofArtifactRef {
    pub network_pair: String,
    pub pipeline_key: PipelineKey,
    pub route: PipelineRoute,
    pub proof_ref: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineTaskKey {
    Proposal {
        pipeline: PipelineKey,
        request: ProposalTaskRequest,
    },
    Aggregate {
        pipeline: PipelineKey,
        request: AggregationTaskRequest,
    },
    Etna {
        pipeline: PipelineKey,
        request: EtnaTaskRequest,
    },
}

impl EngineTaskKey {
    #[must_use]
    pub const fn pipeline_key(&self) -> PipelineKey {
        match self {
            EngineTaskKey::Proposal { pipeline, .. }
            | EngineTaskKey::Aggregate { pipeline, .. }
            | EngineTaskKey::Etna { pipeline, .. } => *pipeline,
        }
    }
}

fn proposal_ready_sort_prefix(proposal_id: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..8].copy_from_slice(&proposal_id.to_be_bytes());
    b
}

fn aggregate_ready_sort_prefix(proposal_ids: &[u64]) -> [u8; 16] {
    let proposal_id = proposal_ids.iter().copied().min().unwrap_or(u64::MAX);
    let mut b = [0u8; 16];
    b[0..8].copy_from_slice(&proposal_id.to_be_bytes());
    b
}

impl ReadyQueueSort for EngineTaskKey {
    fn ready_queue_sort_prefix(&self) -> [u8; 16] {
        match self {
            EngineTaskKey::Proposal { request, .. } => {
                proposal_ready_sort_prefix(request.proposal_id)
            }
            EngineTaskKey::Aggregate { request, .. } => {
                aggregate_ready_sort_prefix(&request.proposal_ids)
            }
            EngineTaskKey::Etna { request, .. } => proposal_ready_sort_prefix(request.last),
        }
    }
}

pub type EngineTaskId = TaskId<EngineTaskKey>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineTask {
    Proposal {
        request: ProposalTaskRequest,
    },
    Preflight {
        request: ProposalTaskRequest,
    },
    Validate {
        request: ProposalTaskRequest,
        preflight_task: EngineTaskId,
    },
    Encode {
        request: ProposalTaskRequest,
        input_task: EngineTaskId,
    },
    ProveProposal {
        request: ProposalTaskRequest,
        input_task: EngineTaskId,
    },
    Aggregate {
        request: AggregationTaskRequest,
        inputs: Vec<AggregateProofInput>,
    },
    /// Durable queue payload used after proving succeeds but artifact publication fails.
    PublishProof {
        task: Box<EngineTask>,
        proof: Box<Proof>,
    },
    Etna {
        request: EtnaTaskRequest,
        stage: Option<ProposalStage>,
    },
}

impl EngineTask {
    #[must_use]
    pub fn with_pending_publication(self, proof: Proof) -> Self {
        match self {
            Self::PublishProof { task, .. } => Self::PublishProof {
                task,
                proof: Box::new(proof),
            },
            task => Self::PublishProof {
                task: Box::new(task),
                proof: Box::new(proof),
            },
        }
    }

    #[must_use]
    pub fn publication_source(&self) -> &Self {
        match self {
            Self::PublishProof { task, .. } => task.publication_source(),
            task => task,
        }
    }
}

pub type EngineOutput = PipelineStageResult<Proof>;

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal_request(proposal_id: u64) -> ProposalTaskRequest {
        ProposalTaskRequest {
            proposal_id,
            l2_block_range: None,
            l1_inclusion_block_number: 0,
            last_anchor_block_number: 0,
            checkpoint: None,
            blob_proof_type: None,
            prover: None,
            graffiti: None,
            prover_config: ProverTaskConfig::default(),
        }
    }

    #[test]
    fn proposal_ready_sort_orders_by_proposal_id_only() {
        let p2 = EngineTaskKey::Proposal {
            pipeline: PipelineKey::ShastaNative,
            request: proposal_request(2),
        };
        let p1_native = EngineTaskKey::Proposal {
            pipeline: PipelineKey::ShastaNative,
            request: proposal_request(1),
        };
        let p1_sp1 = EngineTaskKey::Proposal {
            pipeline: PipelineKey::ShastaSp1,
            request: proposal_request(1),
        };
        let p1_risc0 = EngineTaskKey::Proposal {
            pipeline: PipelineKey::ShastaRisc0,
            request: proposal_request(1),
        };

        assert_eq!(
            p1_native.ready_queue_sort_prefix(),
            p1_sp1.ready_queue_sort_prefix()
        );
        assert_eq!(
            p1_native.ready_queue_sort_prefix(),
            p1_risc0.ready_queue_sort_prefix()
        );

        let mut keys = [p2, p1_native, p1_sp1, p1_risc0];
        keys.sort_by(raiko2_queue::ReadyQueueSort::cmp_for_ready_queue);

        assert!(matches!(
            keys[0],
            EngineTaskKey::Proposal {
                request: ProposalTaskRequest { proposal_id: 1, .. },
                pipeline: PipelineKey::ShastaNative
            }
        ));
        assert!(matches!(
            keys[1],
            EngineTaskKey::Proposal {
                request: ProposalTaskRequest { proposal_id: 1, .. },
                ..
            }
        ));
        assert!(matches!(
            keys[2],
            EngineTaskKey::Proposal {
                request: ProposalTaskRequest { proposal_id: 1, .. },
                ..
            }
        ));
        assert!(matches!(
            keys[3],
            EngineTaskKey::Proposal {
                request: ProposalTaskRequest { proposal_id: 2, .. },
                pipeline: PipelineKey::ShastaNative
            }
        ));
    }

    #[test]
    fn aggregate_ready_sort_stays_with_its_proposal_range() {
        let p2 = EngineTaskKey::Proposal {
            pipeline: PipelineKey::ShastaNative,
            request: proposal_request(2),
        };
        let p1 = EngineTaskKey::Proposal {
            pipeline: PipelineKey::ShastaNative,
            request: proposal_request(1),
        };
        let aggregate = EngineTaskKey::Aggregate {
            pipeline: PipelineKey::ShastaNative,
            request: AggregationTaskRequest {
                request_id: "1-192".to_string(),
                proposal_ids: vec![1, 192],
                prover_config: ProverTaskConfig::default(),
            },
        };

        let mut keys = [p2, p1, aggregate];
        keys.sort_by(raiko2_queue::ReadyQueueSort::cmp_for_ready_queue);

        assert!(matches!(
            keys[0],
            EngineTaskKey::Proposal {
                request: ProposalTaskRequest { proposal_id: 1, .. },
                ..
            }
        ));
        assert!(matches!(keys[1], EngineTaskKey::Aggregate { .. }));
        assert!(matches!(
            keys[2],
            EngineTaskKey::Proposal {
                request: ProposalTaskRequest { proposal_id: 2, .. },
                ..
            }
        ));
    }
}
