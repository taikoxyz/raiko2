//! Conditional Etna resource assembly without landing-state admission.

use std::{collections::BTreeMap, fmt::Display};

use alloy_consensus::Header;
use alloy_primitives::{Address, B256, U256};
use etna_core::{domain::DeploymentDomain, extra_data::ExtraData, params::UINT48_MAX};
use raiko2_guest_common::etna::EtnaAcceptancePolicy;
use raiko2_primitives::{ExecutionWitness, RaikoError, RaikoResult, WitnessHeader};
use raiko2_protocol_etna::{
    input::{
        AnchoredL1Blocks, ConsensusInput, ConsensusRangeInput, LandStatementInput, RangeBlockInput,
        RangeInput,
    },
    l1_history::verify_l1_history,
    range::{RangeBlock, RangeProjectionContext, verify_range_statement_projection},
};
use raiko2_provider::{
    Provider, StorageProofTargets,
    etna::{
        EtnaCometBlock, EtnaCometSource, EtnaL1Source,
        history::{EtnaHistoryRequest, EtnaHistorySource},
    },
};
use raiko2_stateless::read_storage_batch_with_witness_resources;

use super::{
    consensus::collect_consensus,
    execution::{EtnaExecutionResources, collect_execution},
    l1::{add_anchor, collect_anchors, collect_reference},
};

/// Operator-configured read-only sources used for conditional Etna proving.
pub struct EtnaHostSources<'a> {
    /// Existing execution provider for exact L2 blocks, ancestors and witnesses.
    pub l2: &'a dyn Provider,
    /// Exact-height native Comet blocks, certificates and archived validators.
    pub comet: &'a dyn EtnaCometSource,
    /// Exact-hash L1 headers, Inbox proofs and fallback key preimages.
    pub l1: &'a dyn EtnaL1Source,
    /// L1 history openings of the covered anchors relative to the caller's Q.
    pub history: &'a dyn EtnaHistorySource,
}

/// Existing native input and its owned per-block execution resources.
pub struct EtnaHostResources {
    /// Complete native relation inputs for the original statement.
    pub input: ConsensusRangeInput<ExecutionWitness>,
    /// Inline execution witness per covered block.
    pub witnesses: Vec<ExecutionWitness>,
    /// Ordered ancestor windows for those same blocks.
    pub ancestor_headers: Vec<Vec<WitnessHeader>>,
}

pub(super) struct EtnaRange {
    pub(super) parent: u64,
    pub(super) last: u64,
    pub(super) generation: u64,
    pub(super) reference_number: u64,
    pub(super) block_count: usize,
    pub(super) cursor: u64,
}

impl EtnaRange {
    fn from_statement(
        statement: &LandStatementInput,
        policy: &EtnaAcceptancePolicy,
    ) -> RaikoResult<Self> {
        let p = uint48(statement.input.parent_height, "parent height")?;
        let h = uint48(statement.input.last_height, "last height")?;
        let block_count = h
            .checked_sub(p)
            .and_then(|count| usize::try_from(count).ok())
            .filter(|&count| (1..=policy.max_blocks).contains(&count))
            .ok_or_else(|| {
                preflight(
                    "range",
                    "empty, reversed or exceeds configured block budget",
                )
            })?;
        let cursor = uint48(
            statement.forced_inclusion_head_before,
            "forced-inclusion cursor",
        )?;
        if statement.input.forced_inclusion_head != U256::from(cursor) {
            return Err(preflight(
                "range",
                "forced-inclusion consumption is unsupported",
            ));
        }
        if statement.cut_leaves.len() != block_count - 1 {
            return Err(preflight("range", "cut count differs from the exact range"));
        }
        if statement.l1_chain_id != policy.chain.l1_chain_id
            || statement.l2_chain_id != U256::from(policy.chain.l2_chain_id)
            || statement.inbox != policy.chain.inbox
        {
            return Err(preflight(
                "deployment",
                "statement differs from operator policy",
            ));
        }
        Ok(Self {
            parent: p,
            last: h,
            generation: uint48(statement.generation, "generation")?,
            reference_number: uint48(
                statement.input.l1_reference_block_number,
                "reference number",
            )?,
            block_count,
            cursor,
        })
    }
}

fn uint48(value: U256, field: &str) -> RaikoResult<u64> {
    u64::try_from(value)
        .ok()
        .filter(|&value| value <= UINT48_MAX)
        .ok_or_else(|| preflight("range", format_args!("{field} exceeds uint48")))
}

pub(super) fn preflight(context: &str, error: impl Display) -> RaikoError {
    RaikoError::Preflight(format!("Etna {context}: {error}"))
}

pub(super) use super::execution::ResourceBudget;

/// Collects the native resources for exactly the statement's range and L1 reference.
///
/// The origin record supplies consensus bootstrap context. A current L1 checkpoint is
/// unnecessary because landing authenticates the statement's starting identity separately.
/// Supplemental L2 proofs are opened under the exact bound predecessor state roots before
/// assembling the packet. The existing native relation remains the proof authority.
///
/// # Errors
/// Rejects invalid range, policy, source identity, storage, history or resource size.
pub async fn collect_etna_host_resources(
    statement: &LandStatementInput,
    sources: &EtnaHostSources<'_>,
    policy: &EtnaAcceptancePolicy,
    max_resource_bytes: usize,
) -> RaikoResult<EtnaHostResources> {
    policy
        .chain
        .validate()
        .map_err(|err| preflight("deployment", err))?;
    let range = EtnaRange::from_statement(statement, policy)?;
    let mut budget = ResourceBudget::new(max_resource_bytes);
    let reference = collect_reference(sources.l1, statement, &range, policy, &mut budget).await?;
    let origin = reference.origin.start_height;
    let switch_proxy = switch_start_proxy(policy, range.parent, reference.genesis_height)?;
    let consensus = collect_consensus(
        sources.comet,
        statement,
        &range,
        origin,
        switch_proxy,
        policy,
        &mut budget,
    )
    .await?;
    let execution = collect_execution(
        sources.l2,
        statement,
        &consensus.storage_targets,
        policy.max_blocks,
        Some(&mut budget),
    )
    .await?;
    authenticate_storage_resources(&execution, &consensus.storage_targets)?;

    let ProjectedRange {
        blocks: range_blocks,
        covered,
        parent_anchor,
        cursors,
    } = project_range(
        statement,
        policy,
        &range,
        origin,
        &consensus.blocks,
        &execution,
        &mut budget,
    )?;
    let anchors = collect_anchors(
        sources.l1,
        statement.inbox,
        &range,
        &reference,
        &covered,
        parent_anchor,
        &mut budget,
    )
    .await?;
    let parent = consensus
        .parent
        .map(|bootstrap| bootstrap.with_anchor(anchors.parent_header))
        .transpose()?;

    let history_request = EtnaHistoryRequest {
        l1_chain_id: u64::try_from(statement.l1_chain_id)
            .map_err(|_| preflight("history", "L1 chain ID exceeds uint64"))?,
        reference_number: range.reference_number,
        reference_hash: statement.l1_reference_block_hash,
        reference_header: reference.header,
        anchor_headers: anchors.covered_headers,
        limits: policy.history_limits,
    };
    let history = authenticate_history(sources.history, &history_request).await?;

    Ok(EtnaHostResources {
        input: ConsensusRangeInput {
            range: RangeInput {
                blocks: range_blocks,
                statement: statement.clone(),
                post_block_cursors: cursors,
                parent_execution_header: execution.parent_header,
                l1_history: history,
            },
            consensus: ConsensusInput {
                original_blocks: consensus
                    .blocks
                    .into_iter()
                    .map(|block| block.original)
                    .collect(),
                required_commits: consensus.commits,
                origin_fallback_keys: reference.origin_keys,
                reference_state: reference.witness,
                anchors: anchors.committee,
                parent,
            },
        },
        witnesses: execution.witnesses,
        ancestor_headers: execution.ancestor_headers,
    })
}

fn switch_start_proxy(
    policy: &EtnaAcceptancePolicy,
    parent: u64,
    genesis: u64,
) -> RaikoResult<Option<Address>> {
    if parent != genesis || parent == 0 {
        return Ok(None);
    }
    if policy.chain.switch.is_none() || policy.signal_service_proxy.is_zero() {
        return Err(preflight(
            "switch origin",
            "missing trusted switching profile",
        ));
    }
    Ok(Some(policy.signal_service_proxy))
}

async fn authenticate_history(
    source: &dyn EtnaHistorySource,
    request: &EtnaHistoryRequest,
) -> RaikoResult<AnchoredL1Blocks> {
    let history = source.anchored_blocks(request).await?;
    if history.reference_header != request.reference_header
        || !history
            .anchors
            .iter()
            .map(|anchor| &anchor.raw_header)
            .eq(&request.anchor_headers)
    {
        return Err(preflight(
            "history",
            "producer changed Q or covered anchors",
        ));
    }
    history
        .with_proof(request.limits, |proof| {
            verify_l1_history(
                U256::from(request.l1_chain_id),
                request.reference_number,
                request.reference_hash,
                &proof,
            )
            .map(|_| ())
        })
        .map_err(|err| preflight("history budget", err))?
        .map_err(|err| preflight("history proof", err))?;

    Ok(history)
}

struct ProjectedRange {
    blocks: Vec<RangeBlockInput>,
    covered: BTreeMap<u64, B256>,
    parent_anchor: Option<(u64, B256)>,
    cursors: Vec<u64>,
}

fn project_range(
    statement: &LandStatementInput,
    policy: &EtnaAcceptancePolicy,
    range: &EtnaRange,
    origin: u64,
    comet_blocks: &[EtnaCometBlock],
    execution: &EtnaExecutionResources,
    budget: &mut ResourceBudget,
) -> RaikoResult<ProjectedRange> {
    let context = RangeProjectionContext {
        domain: DeploymentDomain {
            l1_chain_id: statement.l1_chain_id,
            l2_chain_id: statement.l2_chain_id,
            inbox: statement.inbox,
            generation: range.generation,
        },
        origin_height: origin,
        parent_height: range.parent,
        last_height: range.last,
        parent_el_hash: statement.parent_hash,
        parent_comet_hash: statement.parent_comet_hash,
        last_el_hash: statement.input.last_block_hash,
        last_comet_hash: statement.input.last_comet_hash,
        max_blocks: policy.max_blocks,
        max_envelope_bytes: policy.max_envelope_bytes,
    };
    let blocks: Vec<_> = comet_blocks
        .iter()
        .zip(&execution.blocks)
        .map(|(comet, el)| RangeBlock {
            comet_header: &comet.block.header,
            comet_transactions: &comet.block.data,
            execution_header: &el.header,
            execution_transactions: &el.body.transactions,
        })
        .collect();
    let cursors = vec![range.cursor; range.block_count];
    let (projections, _) = verify_range_statement_projection(
        &blocks,
        &context,
        &statement.as_statement(),
        &cursors,
        &execution.parent_header,
    )
    .map_err(|err| preflight("range projection", err))?;
    let mut covered = BTreeMap::new();
    let mut range_blocks = Vec::with_capacity(blocks.len());
    for (block, projection) in blocks.iter().zip(&projections) {
        let root = anchor_root(block.execution_header)?;
        add_anchor(&mut covered, projection.anchor_number(), root)?;
        for tx in block.comet_transactions {
            budget.charge(tx.len(), "projected Comet transactions")?;
        }
        for tx in projection.transaction_bytes() {
            budget.charge(tx.len(), "original execution transactions")?;
        }
        range_blocks.push(RangeBlockInput {
            comet_header: block.comet_header.clone(),
            comet_transactions: block.comet_transactions.to_vec(),
            execution_header: block.execution_header.clone(),
            execution_transactions: projection
                .transaction_bytes()
                .iter()
                .map(|bytes| bytes.to_vec())
                .collect(),
        });
    }
    let parent_anchor = if range.parent > origin {
        let header = &execution.parent_header;
        let extra = ExtraData::decode(header.extra_data.as_ref())
            .map_err(|err| preflight("parent anchor", err))?;
        Some((extra.anchor, anchor_root(header)?))
    } else {
        None
    };
    Ok(ProjectedRange {
        blocks: range_blocks,
        covered,
        parent_anchor,
        cursors,
    })
}

fn anchor_root(header: &Header) -> RaikoResult<B256> {
    header
        .parent_beacon_block_root
        .ok_or_else(|| preflight("anchor", "missing header state root"))
}

fn authenticate_storage_resources(
    resources: &EtnaExecutionResources,
    storage_targets: &StorageProofTargets,
) -> RaikoResult<()> {
    let mut predecessor = &resources.parent_header;
    for ((block, witness), targets) in resources
        .blocks
        .iter()
        .zip(&resources.witnesses)
        .zip(storage_targets)
    {
        if !targets.is_empty() {
            let requests: Vec<_> = targets
                .iter()
                .flat_map(|(address, slots)| {
                    slots
                        .iter()
                        .map(|slot| (*address, U256::from_be_bytes(slot.0)))
                })
                .collect();
            read_storage_batch_with_witness_resources(
                predecessor.state_root,
                &requests,
                witness,
                &[],
            )
            .map_err(|err| preflight("exact predecessor storage proof", err))?;
        }
        predecessor = &block.header;
    }
    Ok(())
}
