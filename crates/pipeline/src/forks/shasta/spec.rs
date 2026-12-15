use super::checkpoint_verify::verify_guest_input_checkpoint_against_l2_rpc;
use super::host_l2_chain_spec_from_context;
use super::manifest::ShastaManifestBuilder;
use super::preflight_cache::{
    CANONICAL_PREFLIGHT_SCHEMA_V1, CanonicalPreflightKeyV1, CanonicalPreflightLocatorKeyV1,
    CanonicalPreflightLocatorV1, CanonicalShastaManifestV1, CanonicalShastaPreflightV1,
    CanonicalStatelessInputV1, PreflightCoordinator, chain_rules_fingerprint,
    proposal_event_digest,
};
use crate::{PipelineKey, PipelineSpec, Preflight, ProverBackend, Validation};
use alethia_reth_consensus::validation::ANCHOR_V3_V4_GAS_LIMIT;
use alethia_reth_primitives::{
    addresses::TAIKO_GOLDEN_TOUCH_ADDRESS, transaction::is_allowed_tx_type,
};
use alloy_consensus::{
    Header,
    transaction::{SignerRecoverable, Transaction as _},
};
use alloy_primitives::{Address, B256, Bytes, U256};
use alloy_rlp::{Encodable, Header as RlpHeader};
use alloy_sol_types::{SolCall, sol};
use futures::{StreamExt, stream};
use raiko2_guest_common::prove_shasta_proposal;
use raiko2_primitives::{
    ChainSpec, ExecutionWitness, PreflightRpcClientConfig, ProofContext, ProofType, RaikoError,
    RaikoResult, StatelessInput, SupportedChainSpecs, WitnessStateNode,
    chain_spec::{ForkCondition, ForkId, TaikoFork},
    shasta_checkpoint_storage_slots, storage_slot_key,
};
use raiko2_primitives_shasta::{
    AnchorSourceSpan, GuestInput, build_proof_carry_data_with_chain_spec,
    instance::SHASTA_PROPOSAL_ID_MAX, should_bypass_stalled_anchor_linkage,
    validate_anchor_progression, validate_source_aware_anchor_progression,
    verify_proposal_mode_blob_usage,
};
use raiko2_protocol::ManifestChainSpec;
use raiko2_protocol_shasta::shasta::{
    DerivationSource, ParentBlockContext, ProofCarryData, ProposalMetadata, ShastaEventData,
    ShastaTransitionInput, TransitionInputData,
    constants::{MAX_FORCED_INCLUSIONS_PER_PROPOSAL, UNZEN_DERIVATION_SOURCE_MAX_BLOCKS},
    decode_proposal_id_from_extra_data,
    manifest::BlockManifest,
    prepare_source_manifest_with_max_blocks,
};
use raiko2_provider::{Provider, RpcClientConfig, StorageProofTargets};
use raiko2_stateless::read_parent_storage_with_witness_resources;
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::{Duration, Instant},
};
use tracing::{info, warn};

sol! {
    #[derive(Debug)]
    struct AnchorV4Checkpoint {
        uint48 blockNumber;
        bytes32 blockHash;
        bytes32 stateRoot;
    }

    function anchorV4(AnchorV4Checkpoint _checkpoint) external;
}

const DEFAULT_PREFLIGHT_CHUNK_SIZE: usize = 8;
const DEFAULT_PREFLIGHT_CHUNK_CONCURRENCY: usize = 6;
#[cfg(test)]
const TAIKO_MAINNET_CHAIN_ID: u64 = 167_000;
#[cfg(not(test))]
const PREFLIGHT_RETRY_INITIAL_DELAY: Duration = Duration::from_secs(1);
#[cfg(not(test))]
const PREFLIGHT_RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

/// Shasta hardfork specification.
#[derive(Debug)]
pub struct ShastaSpec<Pr, Bk, Pv> {
    prover: Pr,
    backend: Bk,
    provider: Pv,
    manifest_builder: ShastaManifestBuilder,
    pipeline_key: PipelineKey,
    preflight_coordinator: Option<Arc<PreflightCoordinator>>,
}

impl<Pr, Bk, Pv> ShastaSpec<Pr, Bk, Pv> {
    /// Create a Shasta spec with the default manifest builder.
    pub const fn new(pipeline_key: PipelineKey, prover: Pr, backend: Bk, provider: Pv) -> Self {
        Self {
            prover,
            backend,
            provider,
            manifest_builder: ShastaManifestBuilder::new(),
            pipeline_key,
            preflight_coordinator: None,
        }
    }

    /// Create a Shasta spec using the provided manifest builder.
    pub const fn with_manifest_builder(
        manifest_builder: ShastaManifestBuilder,
        pipeline_key: PipelineKey,
        prover: Pr,
        backend: Bk,
        provider: Pv,
    ) -> Self {
        Self {
            prover,
            backend,
            provider,
            manifest_builder,
            pipeline_key,
            preflight_coordinator: None,
        }
    }

    #[must_use]
    pub fn with_preflight_coordinator(
        mut self,
        preflight_coordinator: Arc<PreflightCoordinator>,
    ) -> Self {
        self.preflight_coordinator = Some(preflight_coordinator);
        self
    }

    #[must_use]
    pub fn with_optional_preflight_coordinator(
        mut self,
        preflight_coordinator: Option<Arc<PreflightCoordinator>>,
    ) -> Self {
        self.preflight_coordinator = preflight_coordinator;
        self
    }
}

#[async_trait::async_trait]
impl<Pr, Bk, Pv> Preflight for ShastaSpec<Pr, Bk, Pv>
where
    Pr: Send + Sync,
    Bk: ProverBackend,
    Pv: Provider,
{
    type Input = GuestInput;

    async fn preflight<P: Provider>(
        &self,
        ctx: &ProofContext,
        provider: &P,
    ) -> RaikoResult<GuestInput> {
        let preflight_started_at = Instant::now();
        let proof_type = proof_type_from_context(ctx);
        let chain_spec = chain_spec_from_context(ctx)?;
        let has_internal_override = has_internal_manifest_override(ctx);
        if has_internal_override && let Some(coordinator) = self.preflight_coordinator.as_ref() {
            coordinator.record_bypass();
        }
        let cache_enabled = self
            .preflight_coordinator
            .as_ref()
            .filter(|_| !has_internal_override);
        let (core, block_count) = if let Some(coordinator) = cache_enabled {
            let l1_chain_spec = l1_chain_spec_from_context(ctx)?;
            let locator_key = canonical_preflight_locator_key(ctx, &l1_chain_spec, &chain_spec)?;
            let locator = coordinator
                .locate(locator_key.clone(), || {
                    resolve_canonical_preflight_locator(ctx, provider, &chain_spec, &locator_key)
                })
                .await?;
            let key = locator.key.clone();
            let core = coordinator
                .canonical(
                    key.clone(),
                    || build_canonical_preflight_for_locator(ctx, provider, &chain_spec, &locator),
                    |core| validate_canonical_preflight(core, &key, &chain_spec),
                )
                .await?;
            (core, locator.block_numbers.len())
        } else {
            let (block_numbers, expected_proposal_id, proposal_event) =
                resolve_preflight_block_range_and_proposal_event(ctx, provider, &chain_spec)
                    .await?;
            let block_count = block_numbers.len();
            let core = build_canonical_preflight_from_parts(
                ctx,
                provider,
                &chain_spec,
                &block_numbers,
                expected_proposal_id,
                proposal_event,
            )
            .await?;
            (Arc::new(core), block_count)
        };
        let input = materialize_guest_input(&core, ctx, &chain_spec, proof_type)?;
        info!(
            proposal_id = ctx.request.proposal_id,
            witness_count = input.witnesses.len(),
            proposal_ancestor_headers = input.proposal_ancestor_headers.len(),
            proposal_state_nodes = input.proposal_state_nodes.len(),
            "shasta guest input ready after tx-list preflight"
        );
        if let Some(verify_rpc) = ctx.preflight.verify_checkpoint_l2_rpc.as_deref() {
            let rpc_client_config = ctx
                .preflight
                .rpc_client_config
                .as_ref()
                .map(preflight_rpc_client_config)
                .unwrap_or_default();
            verify_guest_input_checkpoint_against_l2_rpc(&input, verify_rpc, &rpc_client_config)
                .await?;
        }

        info!(
            proposal_id = ctx.request.proposal_id,
            block_count,
            elapsed_ms = preflight_started_at.elapsed().as_millis(),
            "completed shasta preflight"
        );
        Ok(input)
    }
}

const INTERNAL_MANIFEST_OVERRIDE_KEYS: &[&str] = &[
    "l1_ancestor_headers",
    "l1_header",
    "shasta_data_sources",
    "shasta_manifest_blob_payloads",
    "shasta_manifest_offset",
    "shasta_manifest_payload",
    "shasta_proposal_event",
    "shasta_proposed_event",
    "shasta_validate_manifest",
];

fn has_internal_manifest_override(ctx: &ProofContext) -> bool {
    INTERNAL_MANIFEST_OVERRIDE_KEYS
        .iter()
        .any(|key| ctx.config.get(*key).is_some())
}

fn canonical_preflight_locator_key(
    ctx: &ProofContext,
    l1_chain_spec: &ChainSpec,
    l2_chain_spec: &ChainSpec,
) -> RaikoResult<CanonicalPreflightLocatorKeyV1> {
    extract_block_range(ctx)?;
    let blob_proof_type = ShastaManifestBuilder::resolve_blob_proof_type(ctx)?;
    let l2_block_range = ctx.request.l2_block_range.ok_or_else(|| {
        RaikoError::InvalidRequestConfig(
            "request l2_block_range is required for Shasta preflight".to_string(),
        )
    })?;
    let shasta = ctx.request.shasta.ok_or_else(|| {
        RaikoError::InvalidRequestConfig(
            "request.shasta metadata is required for Shasta preflight".to_string(),
        )
    })?;
    let chain_rules_fingerprint = chain_rules_fingerprint(l1_chain_spec, l2_chain_spec)
        .map_err(|error| RaikoError::Serialization(error.to_string()))?;
    Ok(CanonicalPreflightLocatorKeyV1 {
        schema: CANONICAL_PREFLIGHT_SCHEMA_V1,
        blob_proof_type,
        l1_chain_id: ctx.request.l1_chain_id,
        l2_chain_id: ctx.request.l2_chain_id,
        proposal_id: ctx.request.proposal_id,
        l2_block_range,
        l1_inclusion_block_number: shasta.l1_inclusion_block_number,
        last_anchor_block_number: shasta.last_anchor_block_number,
        checkpoint: shasta.checkpoint,
        chain_rules_fingerprint,
    })
}

async fn resolve_canonical_preflight_locator<P: Provider>(
    ctx: &ProofContext,
    provider: &P,
    chain_spec: &ChainSpec,
    locator_key: &CanonicalPreflightLocatorKeyV1,
) -> RaikoResult<CanonicalPreflightLocatorV1> {
    let (block_numbers, expected_proposal_id, proposal_event) =
        resolve_preflight_block_range_and_proposal_event(ctx, provider, chain_spec).await?;
    let inclusion_headers =
        retry_shasta_preflight_operation("fetch shasta l1 inclusion header", || async {
            provider
                .batch_l1_headers(&[locator_key.l1_inclusion_block_number])
                .await
        })
        .await?;
    if inclusion_headers.len() != 1 {
        return Err(RaikoError::Preflight(format!(
            "provider returned {} L1 inclusion headers for 1 requested block",
            inclusion_headers.len()
        )));
    }
    let inclusion_header = inclusion_headers
        .into_iter()
        .next()
        .expect("one inclusion header was checked");
    if inclusion_header.number != locator_key.l1_inclusion_block_number {
        return Err(RaikoError::Preflight(format!(
            "L1 inclusion header number mismatch: expected {}, got {}",
            locator_key.l1_inclusion_block_number, inclusion_header.number
        )));
    }
    let proposal_event_digest = proposal_event_digest(&proposal_event)
        .map_err(|error| RaikoError::Serialization(error.to_string()))?;
    Ok(CanonicalPreflightLocatorV1 {
        key: CanonicalPreflightKeyV1 {
            schema: CANONICAL_PREFLIGHT_SCHEMA_V1,
            blob_proof_type: locator_key.blob_proof_type,
            l1_chain_id: locator_key.l1_chain_id,
            l2_chain_id: locator_key.l2_chain_id,
            proposal_id: locator_key.proposal_id,
            l2_block_range: locator_key.l2_block_range,
            l1_inclusion_block_number: locator_key.l1_inclusion_block_number,
            last_anchor_block_number: locator_key.last_anchor_block_number,
            checkpoint: locator_key.checkpoint,
            l1_inclusion_hash: inclusion_header.hash_slow(),
            proposal_event_digest,
            chain_rules_fingerprint: locator_key.chain_rules_fingerprint,
        },
        block_numbers,
        expected_proposal_id,
        proposal_event,
    })
}

const fn preflight_rpc_client_config(config: &PreflightRpcClientConfig) -> RpcClientConfig {
    RpcClientConfig {
        timeout_ms: config.timeout_ms,
        concurrency_limit: config.concurrency_limit,
        retry: raiko2_provider::RpcRetryConfig {
            max_attempts: config.retry.max_attempts,
            initial_backoff_ms: config.retry.initial_backoff_ms,
            compute_units_per_second: config.retry.compute_units_per_second,
        },
    }
}

async fn resolve_preflight_block_range_and_proposal_event<P: Provider>(
    ctx: &ProofContext,
    provider: &P,
    chain_spec: &ChainSpec,
) -> RaikoResult<(Vec<u64>, u64, ShastaEventData)> {
    let (block_numbers, expected_proposal_id) = extract_block_range(ctx)?;
    let first_block_no = block_numbers.first().copied().ok_or_else(|| {
        RaikoError::InvalidRequestConfig("request l2_block_range is empty".to_string())
    })?;
    let proposal_block = fetch_preflight_proposal_block(provider, first_block_no).await?;
    ensure_unzen_preflight_timestamp(chain_spec, first_block_no, proposal_block.header.timestamp)?;
    let proposal_event = resolve_shasta_proposal_event(
        ctx,
        provider,
        chain_spec,
        std::slice::from_ref(&proposal_block),
    )
    .await?;
    validate_derivation_source_block_limit(
        block_numbers.len(),
        &proposal_event.proposal.sources,
        first_block_no,
        proposal_event.proposal.timestamp.to::<u64>(),
        chain_spec,
    )?;
    Ok((block_numbers, expected_proposal_id, proposal_event))
}

async fn fetch_preflight_witnesses<P: Provider>(
    provider: &P,
    chain_spec: &ChainSpec,
    proposal_id: u64,
    blocks: &[reth_ethereum_primitives::Block],
    tx_list_witness: PreflightTxListWitness<'_>,
) -> RaikoResult<Vec<StatelessInput>> {
    ensure_unzen_preflight_blocks(chain_spec, blocks)?;
    let block_numbers = blocks
        .iter()
        .map(|block| block.header.number)
        .collect::<Vec<_>>();
    let chunk_size = preflight_chunk_size();
    let chunk_concurrency = preflight_chunk_concurrency();
    info!(
        proposal_id,
        block_count = block_numbers.len(),
        chunk_size,
        chunk_concurrency,
        "starting shasta preflight"
    );
    if let Some(tx_lists) = tx_list_witness.tx_lists
        && tx_lists.len() != blocks.len()
    {
        return Err(RaikoError::Preflight(format!(
            "tx list count ({}) does not match block count ({})",
            tx_lists.len(),
            blocks.len()
        )));
    }
    let tx_lists = tx_list_witness.tx_lists;
    let canonical_block_matches_manifest = tx_list_witness.canonical_block_matches_manifest;
    let chunked_inputs = (0..blocks.len())
        .step_by(chunk_size)
        .enumerate()
        .map(|(chunk_index, start)| (chunk_index, start, (start + chunk_size).min(blocks.len())))
        .collect::<Vec<_>>();
    let chunk_count = chunked_inputs.len();
    let mut chunk_results: Vec<(usize, Vec<StatelessInput>)> = stream::iter(chunked_inputs)
        .map(|(chunk_index, start, end)| {
            let chain_spec = chain_spec.clone();
            let chunk_blocks = &blocks[start..end];
            let chunk_tx_lists = tx_lists.map(|tx_lists| &tx_lists[start..end]);
            async move {
                let chunk_block_numbers = chunk_blocks
                    .iter()
                    .map(|block| block.header.number)
                    .collect::<Vec<_>>();
                let operation = preflight_chunk_operation(
                    proposal_id,
                    chunk_index,
                    chunk_count,
                    &chunk_block_numbers,
                    chunk_tx_lists.is_some(),
                );
                retry_shasta_preflight_operation(&operation, || {
                    let chain_spec = chain_spec.clone();
                    async {
                        fetch_preflight_chunk(
                            provider,
                            proposal_id,
                            chunk_index,
                            chunk_count,
                            chunk_blocks,
                            PreflightTxListWitness {
                                tx_lists: chunk_tx_lists,
                                canonical_block_matches_manifest,
                            },
                            chain_spec,
                        )
                        .await
                    }
                })
                .await
            }
        })
        .buffer_unordered(chunk_concurrency)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<RaikoResult<Vec<_>>>()?;
    chunk_results.sort_by_key(|(chunk_index, _)| *chunk_index);
    Ok(chunk_results
        .into_iter()
        .flat_map(|(_, chunk)| chunk)
        .collect())
}

async fn fetch_preflight_blocks<P: Provider>(
    provider: &P,
    block_numbers: &[u64],
) -> RaikoResult<Vec<reth_ethereum_primitives::Block>> {
    retry_shasta_preflight_operation("fetch shasta preflight blocks", || async {
        let blocks = provider.batch_blocks(block_numbers).await?;
        validate_fetched_block_numbers(block_numbers, &blocks)?;
        Ok(blocks)
    })
    .await
}

async fn build_preflight_manifest<P: Provider>(
    ctx: &ProofContext,
    provider: &P,
    _chain_spec: &ChainSpec,
    blocks: &[reth_ethereum_primitives::Block],
    proposal_event: ShastaEventData,
) -> RaikoResult<raiko2_protocol_shasta::TaikoManifest> {
    let mut manifest =
        ShastaManifestBuilder::taiko_manifest_with_event(ctx, blocks, proposal_event)?;
    if manifest.data_sources.is_empty() && !manifest.proposal_event.proposal.sources.is_empty() {
        let l1_chain_spec = l1_chain_spec_from_context(ctx)?;
        manifest.data_sources =
            retry_shasta_preflight_operation("fetch shasta data sources", || async {
                provider
                    .shasta_data_sources(
                        &l1_chain_spec,
                        &manifest.proposal_event,
                        manifest.blob_proof_type,
                    )
                    .await
            })
            .await?;
    }
    Ok(manifest)
}

#[derive(Clone, Debug)]
struct PreflightSourceData {
    manifest_blocks: Vec<BlockManifest>,
    source_spans: Vec<AnchorSourceSpan>,
}

async fn build_canonical_preflight_for_locator<P: Provider>(
    ctx: &ProofContext,
    provider: &P,
    chain_spec: &ChainSpec,
    locator: &CanonicalPreflightLocatorV1,
) -> RaikoResult<CanonicalShastaPreflightV1> {
    build_canonical_preflight_from_parts(
        ctx,
        provider,
        chain_spec,
        &locator.block_numbers,
        locator.expected_proposal_id,
        locator.proposal_event.clone(),
    )
    .await
}

async fn build_canonical_preflight_from_parts<P: Provider>(
    ctx: &ProofContext,
    provider: &P,
    chain_spec: &ChainSpec,
    block_numbers: &[u64],
    expected_proposal_id: u64,
    proposal_event: ShastaEventData,
) -> RaikoResult<CanonicalShastaPreflightV1> {
    let first_block_no = block_numbers.first().copied().ok_or_else(|| {
        RaikoError::Preflight("cannot build Shasta preflight without blocks".to_string())
    })?;
    ensure_unzen_preflight_timestamp(
        chain_spec,
        first_block_no,
        proposal_event.proposal.timestamp.to::<u64>(),
    )?;
    let blocks = fetch_preflight_blocks(provider, block_numbers).await?;
    ensure_unzen_preflight_blocks(chain_spec, &blocks)?;
    let mut manifest =
        build_preflight_manifest(ctx, provider, chain_spec, &blocks, proposal_event).await?;
    let parent_block =
        fetch_preflight_parent_block_for_tx_lists(provider, &manifest, &blocks).await?;
    let source_data =
        derive_preflight_source_data(chain_spec, &manifest, parent_block.as_ref(), &blocks)?;
    let tx_lists = derive_preflight_tx_lists(source_data.as_ref(), &blocks)?;
    let canonical_block_matches_manifest = source_data
        .as_ref()
        .is_some_and(|data| executed_transactions_match_manifest(&blocks, &data.manifest_blocks));
    hydrate_shasta_l1_headers(
        provider,
        chain_spec.chain_id,
        &blocks,
        &mut manifest,
        source_data
            .as_ref()
            .map(|source_data| source_data.source_spans.as_slice()),
    )
    .await?;
    info!(
        proposal_id = ctx.request.proposal_id,
        block_count = block_numbers.len(),
        tx_list_count = tx_lists.as_ref().map(Vec::len).unwrap_or_default(),
        "derived shasta tx-list witness inputs"
    );
    let mut witnesses = fetch_preflight_witnesses(
        provider,
        chain_spec,
        ctx.request.proposal_id,
        &blocks,
        PreflightTxListWitness {
            tx_lists: tx_lists.as_deref(),
            canonical_block_matches_manifest,
        },
    )
    .await?;
    hydrate_shasta_parent_checkpoint_witness(
        provider,
        chain_spec,
        &blocks,
        &manifest,
        source_data
            .as_ref()
            .map(|source_data| source_data.source_spans.as_slice()),
        &mut witnesses,
    )
    .await?;
    info!(
        proposal_id = ctx.request.proposal_id,
        witness_count = witnesses.len(),
        first_witness_block = witnesses.first().map(|witness| witness.block.header.number),
        last_witness_block = witnesses.last().map(|witness| witness.block.header.number),
        "shasta tx-list witnesses ready"
    );
    validate_block_range(&witnesses, expected_proposal_id)?;
    Ok(build_canonical_preflight(manifest, witnesses))
}

fn build_canonical_preflight(
    manifest: raiko2_protocol_shasta::TaikoManifest,
    witnesses: Vec<StatelessInput>,
) -> CanonicalShastaPreflightV1 {
    let mut input = GuestInput {
        taiko: manifest,
        witnesses,
        proof_carry_data: raiko2_protocol_shasta::shasta::ProofCarryData::default(),
        proposal_ancestor_headers: Vec::new(),
        proposal_state_nodes: Vec::new(),
    };
    input.compact_proposal_witness_data();
    canonicalize_guest_input(&input)
}

pub(crate) fn canonicalize_guest_input(input: &GuestInput) -> CanonicalShastaPreflightV1 {
    CanonicalShastaPreflightV1 {
        manifest: CanonicalShastaManifestV1 {
            proposal_id: input.taiko.proposal_id,
            l1_header: input.taiko.l1_header.clone(),
            proposal_event: input.taiko.proposal_event.clone(),
            blob_proof_type: input.taiko.blob_proof_type,
            data_sources: input.taiko.data_sources.clone(),
            l1_ancestor_headers: input.taiko.l1_ancestor_headers.clone(),
        },
        witnesses: input
            .witnesses
            .iter()
            .map(|witness| CanonicalStatelessInputV1 {
                block: witness.block.clone(),
                witness: witness.witness.clone(),
                accounts: witness.accounts.clone(),
            })
            .collect(),
        proposal_ancestor_headers: input.proposal_ancestor_headers.clone(),
        proposal_state_nodes: input.proposal_state_nodes.clone(),
    }
}

pub(crate) fn materialize_guest_input(
    core: &CanonicalShastaPreflightV1,
    ctx: &ProofContext,
    trusted_chain_spec: &ChainSpec,
    proof_type: ProofType,
) -> RaikoResult<GuestInput> {
    let requested_blob_proof_type = ShastaManifestBuilder::resolve_blob_proof_type(ctx)?;
    if requested_blob_proof_type != core.manifest.blob_proof_type {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "cached blob proof type mismatch: expected {requested_blob_proof_type:?}, got {:?}",
            core.manifest.blob_proof_type
        )));
    }

    let mut input = GuestInput {
        taiko: raiko2_protocol_shasta::TaikoManifest {
            proposal_id: core.manifest.proposal_id,
            l1_header: core.manifest.l1_header.clone(),
            proposal_event: core.manifest.proposal_event.clone(),
            chain_spec: ManifestChainSpec {
                name: trusted_chain_spec.name.clone(),
                chain_id: trusted_chain_spec.chain_id,
                is_taiko: trusted_chain_spec.is_taiko,
            },
            prover_data: ShastaManifestBuilder::parse_prover_data(ctx)?,
            blob_proof_type: core.manifest.blob_proof_type,
            data_sources: core.manifest.data_sources.clone(),
            l1_ancestor_headers: core.manifest.l1_ancestor_headers.clone(),
        },
        witnesses: core
            .witnesses
            .iter()
            .map(|witness| StatelessInput {
                block: witness.block.clone(),
                chain_spec: trusted_chain_spec.clone(),
                witness: witness.witness.clone(),
                accounts: witness.accounts.clone(),
            })
            .collect(),
        proof_carry_data: raiko2_protocol_shasta::shasta::ProofCarryData::default(),
        proposal_ancestor_headers: core.proposal_ancestor_headers.clone(),
        proposal_state_nodes: core.proposal_state_nodes.clone(),
    };
    input.proof_carry_data =
        build_proof_carry_data_with_chain_spec(&input, proof_type, trusted_chain_spec)?;
    Ok(input)
}

fn preflight_chunk_size() -> usize {
    std::env::var("PREFLIGHT_CHUNK_SIZE")
        .or_else(|_| std::env::var("PREFETCH_CHUNK_SIZE"))
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_PREFLIGHT_CHUNK_SIZE)
}

fn preflight_chunk_concurrency() -> usize {
    std::env::var("PREFLIGHT_CHUNK_CONCURRENCY")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_PREFLIGHT_CHUNK_CONCURRENCY)
}

fn preflight_chunk_operation(
    proposal_id: u64,
    chunk_index: usize,
    chunk_count: usize,
    block_numbers: &[u64],
    tx_list_witness: bool,
) -> String {
    let block_range = match (block_numbers.first(), block_numbers.last()) {
        (Some(first), Some(last)) => format!("{first}..{last}"),
        _ => "<empty>".to_string(),
    };
    format!(
        "shasta preflight chunk {chunk_index} proposal_id={proposal_id} chunk_count={chunk_count} blocks={block_range} block_count={} tx_list_witness={tx_list_witness}",
        block_numbers.len()
    )
}

const fn preflight_retry_initial_delay() -> Duration {
    #[cfg(test)]
    {
        Duration::from_millis(1)
    }
    #[cfg(not(test))]
    {
        PREFLIGHT_RETRY_INITIAL_DELAY
    }
}

const fn preflight_retry_max_delay() -> Duration {
    #[cfg(test)]
    {
        Duration::from_millis(2)
    }
    #[cfg(not(test))]
    {
        PREFLIGHT_RETRY_MAX_DELAY
    }
}

async fn retry_shasta_preflight_operation<T, F, Fut>(operation: &str, mut run: F) -> RaikoResult<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = RaikoResult<T>>,
{
    let mut attempt = 1_u64;
    let mut delay = preflight_retry_initial_delay();
    let max_delay = preflight_retry_max_delay();

    loop {
        match run().await {
            Ok(value) => {
                if attempt > 1 {
                    info!(
                        operation,
                        attempts = attempt,
                        "shasta preflight operation succeeded after retry"
                    );
                }
                return Ok(value);
            }
            Err(err) if retryable_shasta_preflight_error(&err) => {
                warn!(
                    operation,
                    attempt,
                    delay_ms = delay.as_millis(),
                    error = %err,
                    "retrying shasta preflight operation"
                );
                tokio::time::sleep(delay).await;
                attempt = attempt.saturating_add(1);
                delay = delay.saturating_mul(2).min(max_delay);
            }
            Err(err) => return Err(err),
        }
    }
}

const fn retryable_shasta_preflight_error(err: &RaikoError) -> bool {
    matches!(
        err,
        RaikoError::RPC(_)
            | RaikoError::RpcWithContext { .. }
            | RaikoError::Provider(_)
            | RaikoError::Io(_)
            | RaikoError::IoWithPath { .. }
    )
}

struct PreflightTxListWitness<'a> {
    tx_lists: Option<&'a [Bytes]>,
    canonical_block_matches_manifest: bool,
}

async fn fetch_preflight_chunk_witnesses<P: Provider>(
    provider: &P,
    block_numbers: &[u64],
    tx_list_witness: PreflightTxListWitness<'_>,
) -> RaikoResult<(Vec<ExecutionWitness>, u128)> {
    let started_at = Instant::now();
    let witnesses = if let Some(tx_lists) = tx_list_witness.tx_lists {
        match provider
            .batch_witnesses_with_tx_lists(block_numbers, tx_lists)
            .await
        {
            Ok(witnesses) => witnesses,
            Err(err)
                if tx_list_witness.canonical_block_matches_manifest
                    && tx_list_debug_size_limited(&err) =>
            {
                warn!(
                    error = %err,
                    "falling back to canonical Shasta witnesses because the executed block matches the manifest and debug_executionWitnessForTxList rejected the tx-list size"
                );
                provider.batch_witnesses(block_numbers).await?
            }
            Err(err) => return Err(err),
        }
    } else {
        provider.batch_witnesses(block_numbers).await?
    };
    Ok((witnesses, started_at.elapsed().as_millis()))
}

fn tx_list_debug_size_limited(err: &RaikoError) -> bool {
    let (RaikoError::RPC(message)
    | RaikoError::Provider(message)
    | RaikoError::RpcWithContext { message, .. }) = err
    else {
        return false;
    };
    let lower = message.to_ascii_lowercase();
    lower.contains("exceeds raw limit")
        || lower.contains("exceeds block da limit")
        || lower.contains("exceeds block data limit")
}

fn executed_transactions_match_manifest(
    blocks: &[reth_ethereum_primitives::Block],
    manifest_blocks: &[BlockManifest],
) -> bool {
    blocks.len() == manifest_blocks.len()
        && blocks
            .iter()
            .zip(manifest_blocks)
            .all(|(block, manifest_block)| {
                block
                    .body
                    .transactions()
                    .skip(1)
                    .map(encode_tx_for_rlp_list)
                    .eq(manifest_block
                        .transactions
                        .iter()
                        .map(encode_tx_for_rlp_list))
            })
}

fn derived_tx_list_signers(tx_list: &Bytes) -> RaikoResult<Vec<Address>> {
    let transactions: Vec<reth_ethereum_primitives::TransactionSigned> =
        alloy_rlp::decode_exact(tx_list.as_ref()).map_err(|err| {
            RaikoError::Preflight(format!(
                "failed decode derived tx list for signer proofs: {err}"
            ))
        })?;

    Ok(transactions
        .iter()
        .skip(1)
        .filter(|tx| is_allowed_tx_type(*tx))
        .filter_map(|tx| tx.recover_signer().ok())
        .collect())
}

fn collect_preflight_account_targets(tx_list: Option<&Bytes>) -> RaikoResult<Vec<Address>> {
    let mut targets = vec![Address::from(TAIKO_GOLDEN_TOUCH_ADDRESS)];
    if let Some(tx_list) = tx_list {
        targets.extend(derived_tx_list_signers(tx_list)?);
    }
    targets.sort_unstable();
    targets.dedup();
    Ok(targets)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParentCheckpointValidationScope {
    All,
    ForcedPrefix(usize),
}

fn parent_checkpoint_validation_scope(
    anchor_block_numbers: &[u64],
    source_spans: Option<&[AnchorSourceSpan]>,
    last_anchor_block_number: u64,
    origin_block_number: u64,
    chain_id: u64,
) -> RaikoResult<Option<ParentCheckpointValidationScope>> {
    if should_bypass_stalled_anchor_linkage(
        anchor_block_numbers,
        last_anchor_block_number,
        origin_block_number,
        chain_id,
    ) {
        return Ok(Some(ParentCheckpointValidationScope::All));
    }

    let Some(source_spans) = source_spans else {
        return Ok(None);
    };
    let plan = validate_source_aware_anchor_progression(
        anchor_block_numbers,
        source_spans,
        last_anchor_block_number,
        origin_block_number,
        chain_id,
    )
    .map_err(RaikoError::Preflight)?;
    if plan.requires_parent_checkpoint {
        Ok(Some(ParentCheckpointValidationScope::ForcedPrefix(
            plan.l1_header_anchor_start_index,
        )))
    } else {
        Ok(None)
    }
}

async fn fetch_parent_checkpoint_witness_nodes<P: Provider>(
    provider: &P,
    witness_block_number: u64,
    checkpoint_store: Address,
    checkpoint_block_number: u64,
) -> RaikoResult<Vec<WitnessStateNode>> {
    let block_numbers = [witness_block_number];
    let (block_hash_slot, state_root_slot) =
        shasta_checkpoint_storage_slots(checkpoint_block_number);
    let targets: StorageProofTargets = vec![vec![(
        checkpoint_store,
        vec![
            storage_slot_key(block_hash_slot),
            storage_slot_key(state_root_slot),
        ],
    )]];
    let mut checkpoint_witness_nodes = retry_shasta_preflight_operation(
        "fetch shasta parent checkpoint storage proof",
        || async {
            provider
                .batch_storage_proof_witnesses(&block_numbers, &targets)
                .await
        },
    )
    .await?;
    if checkpoint_witness_nodes.len() != 1 {
        return Err(RaikoError::Provider(format!(
            "provider returned {} checkpoint proof witness batches for 1 requested block",
            checkpoint_witness_nodes.len()
        )));
    }
    let nodes = checkpoint_witness_nodes.remove(0);
    if nodes.is_empty() {
        return Err(RaikoError::Provider(
            "provider returned no checkpoint proof witness nodes for Shasta parent checkpoint"
                .to_string(),
        ));
    }
    Ok(nodes)
}

async fn hydrate_shasta_parent_checkpoint_witness<P: Provider>(
    provider: &P,
    chain_spec: &ChainSpec,
    blocks: &[reth_ethereum_primitives::Block],
    manifest: &raiko2_protocol_shasta::TaikoManifest,
    source_spans: Option<&[AnchorSourceSpan]>,
    witnesses: &mut [StatelessInput],
) -> RaikoResult<()> {
    let proposal = &manifest.proposal_event.proposal;
    let origin_block_number = proposal.originBlockNumber.to::<u64>();
    let anchor_checkpoints = blocks
        .iter()
        .map(decode_anchor_checkpoint)
        .collect::<RaikoResult<Vec<_>>>()?;
    let anchor_block_numbers = anchor_checkpoints
        .iter()
        .map(|checkpoint| checkpoint.block_number)
        .collect::<Vec<_>>();
    let last_anchor_block_number = manifest
        .prover_data
        .last_anchor_block_number
        .unwrap_or_default();
    let Some(validation_scope) = parent_checkpoint_validation_scope(
        &anchor_block_numbers,
        source_spans,
        last_anchor_block_number,
        origin_block_number,
        chain_spec.chain_id,
    )?
    else {
        return Ok(());
    };

    let checkpoint_store = chain_spec.checkpoint_store_contract.ok_or_else(|| {
        RaikoError::InvalidRequestConfig(
            "chain_spec.checkpoint_store_contract required for stalled Shasta anchor validation"
                .to_string(),
        )
    })?;
    let first_witness = witnesses.first_mut().ok_or_else(|| {
        RaikoError::Preflight(
            "cannot hydrate Shasta checkpoint proof without witnesses".to_string(),
        )
    })?;
    let nodes = fetch_parent_checkpoint_witness_nodes(
        provider,
        first_witness.block.header.number,
        checkpoint_store,
        last_anchor_block_number,
    )
    .await?;
    first_witness.witness.state.extend(nodes);
    first_witness.witness.state = ExecutionWitness::canonicalize_state_nodes(std::mem::take(
        &mut first_witness.witness.state,
    ));
    let parent_checkpoint =
        parent_checkpoint_from_witness(chain_spec, first_witness, last_anchor_block_number)?;
    match validation_scope {
        ParentCheckpointValidationScope::All => {
            validate_anchor_checkpoints_match_parent(
                &anchor_checkpoints,
                &parent_checkpoint,
                "anchor checkpoint",
            )?;
        }
        ParentCheckpointValidationScope::ForcedPrefix(forced_prefix_len) => {
            let forced_checkpoints =
                anchor_checkpoints.get(..forced_prefix_len).ok_or_else(|| {
                    RaikoError::Preflight(format!(
                        "invalid forced inclusion anchor checkpoint range {forced_prefix_len}"
                    ))
                })?;
            validate_anchor_checkpoints_match_parent(
                forced_checkpoints,
                &parent_checkpoint,
                "forced inclusion anchor checkpoint",
            )?;
        }
    }
    Ok(())
}

async fn fetch_preflight_chunk<P: Provider>(
    provider: &P,
    proposal_id: u64,
    chunk_index: usize,
    chunk_count: usize,
    blocks: &[reth_ethereum_primitives::Block],
    tx_list_witness: PreflightTxListWitness<'_>,
    chain_spec: ChainSpec,
) -> RaikoResult<(usize, Vec<StatelessInput>)> {
    let PreflightTxListWitness {
        tx_lists,
        canonical_block_matches_manifest,
    } = tx_list_witness;
    let block_numbers = blocks
        .iter()
        .map(|block| block.header.number)
        .collect::<Vec<_>>();
    let chunk_started_at = Instant::now();
    info!(
        proposal_id,
        chunk_index,
        chunk_count,
        first_block = block_numbers.first().copied(),
        last_block = block_numbers.last().copied(),
        block_count = block_numbers.len(),
        tx_list_witness = tx_lists.is_some(),
        "starting shasta preflight chunk"
    );
    if let Some(tx_lists) = tx_lists
        && tx_lists.len() != blocks.len()
    {
        return Err(RaikoError::Preflight(format!(
            "tx-list witness count ({}) does not match block count ({})",
            tx_lists.len(),
            blocks.len()
        )));
    }
    let (witnesses, witnesses_elapsed_ms) = fetch_preflight_chunk_witnesses(
        provider,
        &block_numbers,
        PreflightTxListWitness {
            tx_lists,
            canonical_block_matches_manifest,
        },
    )
    .await?;
    let account_targets = blocks
        .iter()
        .enumerate()
        .map(|(index, _)| {
            collect_preflight_account_targets(tx_lists.map(|tx_lists| &tx_lists[index]))
        })
        .collect::<RaikoResult<Vec<_>>>()?;
    let accounts_started_at = Instant::now();
    let accounts = provider
        .batch_accounts(&block_numbers, &account_targets)
        .await?;
    let accounts_elapsed_ms = accounts_started_at.elapsed().as_millis();

    if blocks.len() != witnesses.len() || blocks.len() != accounts.len() {
        return Err(RaikoError::InvalidRequestConfig(
            "Provider returned mismatched input lengths".to_string(),
        ));
    }

    let witnesses = blocks
        .iter()
        .cloned()
        .zip(witnesses)
        .zip(accounts)
        .map(|((block, witness), accounts)| StatelessInput {
            block,
            chain_spec: chain_spec.clone(),
            witness,
            accounts: accounts.into_iter().collect(),
        })
        .collect::<Vec<_>>();

    info!(
        proposal_id,
        chunk_index,
        chunk_count,
        first_block = block_numbers.first().copied(),
        last_block = block_numbers.last().copied(),
        block_count = block_numbers.len(),
        tx_list_witness = tx_lists.is_some(),
        witnesses_elapsed_ms,
        accounts_elapsed_ms,
        total_elapsed_ms = chunk_started_at.elapsed().as_millis(),
        "completed shasta preflight chunk"
    );
    Ok((chunk_index, witnesses))
}

fn derive_preflight_source_data(
    chain_spec: &ChainSpec,
    manifest: &raiko2_protocol_shasta::TaikoManifest,
    parent_block: Option<&reth_ethereum_primitives::Block>,
    blocks: &[reth_ethereum_primitives::Block],
) -> RaikoResult<Option<PreflightSourceData>> {
    let sources = &manifest.proposal_event.proposal.sources;
    if sources.is_empty() {
        return Ok(None);
    }
    if sources.len() != manifest.data_sources.len() {
        return Err(RaikoError::Preflight(format!(
            "data source count ({}) does not match proposal source count ({})",
            manifest.data_sources.len(),
            sources.len()
        )));
    }

    let proposal_timestamp = manifest.proposal_event.proposal.timestamp.to::<u64>();
    let fork_timestamp = shasta_fork_timestamp_for_chain_spec(chain_spec)?;
    let mut parent = preflight_parent_context(
        parent_block.ok_or_else(|| {
            RaikoError::Preflight("cannot derive Shasta tx lists without parent block".to_string())
        })?,
        manifest,
    );
    let meta = ProposalMetadata {
        proposal_timestamp,
        origin_block_number: manifest
            .proposal_event
            .proposal
            .originBlockNumber
            .to::<u64>(),
        proposer: manifest.proposal_event.proposal.proposer,
        chain_id: chain_spec.chain_id,
    };

    let mut manifest_blocks = Vec::new();
    let mut source_spans = Vec::with_capacity(sources.len());
    for (source_index, source) in sources.iter().enumerate() {
        let source_manifest = prepare_source_manifest_with_max_blocks(
            source,
            manifest.data_sources.get(source_index),
            parent,
            meta,
            fork_timestamp,
            UNZEN_DERIVATION_SOURCE_MAX_BLOCKS,
        )
        .map_err(|err| {
            RaikoError::Preflight(format!(
                "failed to decode Shasta tx-list source {source_index}: {err}"
            ))
        })?;
        let block_count = source_manifest.blocks.len();
        for block in source_manifest.blocks {
            parent = ParentBlockContext {
                timestamp: block.timestamp,
                gas_limit: block.gas_limit.saturating_add(ANCHOR_V3_V4_GAS_LIMIT),
                block_number: parent.block_number + 1,
                anchor_block_number: block.anchor_block_number,
            };
            manifest_blocks.push(block);
        }
        source_spans.push(AnchorSourceSpan {
            is_forced_inclusion: source.isForcedInclusion,
            block_count,
        });
    }

    if manifest_blocks.len() != blocks.len() {
        return Err(RaikoError::Preflight(format!(
            "derived tx-list block count ({}) does not match fetched block count ({})",
            manifest_blocks.len(),
            blocks.len()
        )));
    }

    Ok(Some(PreflightSourceData {
        manifest_blocks,
        source_spans,
    }))
}

fn derive_preflight_tx_lists(
    source_data: Option<&PreflightSourceData>,
    blocks: &[reth_ethereum_primitives::Block],
) -> RaikoResult<Option<Vec<Bytes>>> {
    let Some(source_data) = source_data else {
        return Ok(None);
    };

    if source_data.manifest_blocks.len() != blocks.len() {
        return Err(RaikoError::Preflight(format!(
            "manifest block count ({}) does not match fetched block count ({})",
            source_data.manifest_blocks.len(),
            blocks.len()
        )));
    }

    blocks
        .iter()
        .zip(source_data.manifest_blocks.iter())
        .map(|(block, manifest_block)| encode_replay_tx_list(block, manifest_block))
        .collect::<RaikoResult<Vec<_>>>()
        .map(Some)
}

async fn fetch_preflight_parent_block_for_tx_lists<P: Provider>(
    provider: &P,
    manifest: &raiko2_protocol_shasta::TaikoManifest,
    blocks: &[reth_ethereum_primitives::Block],
) -> RaikoResult<Option<reth_ethereum_primitives::Block>> {
    if manifest.proposal_event.proposal.sources.is_empty() {
        return Ok(None);
    }
    let first_block = blocks.first().ok_or_else(|| {
        RaikoError::Preflight("cannot fetch Shasta tx-list parent without blocks".to_string())
    })?;
    let parent_block_number = first_block.header.number.checked_sub(1).ok_or_else(|| {
        RaikoError::Preflight("cannot derive Shasta tx-list parent for block 0".to_string())
    })?;
    let parent_blocks =
        retry_shasta_preflight_operation("fetch shasta tx-list parent block", || async {
            let requested = [parent_block_number];
            let parent_blocks = provider.batch_blocks(&requested).await?;
            validate_fetched_block_numbers(&requested, &parent_blocks)?;
            Ok(parent_blocks)
        })
        .await?;
    parent_blocks.into_iter().next().map_or_else(
        || {
            Err(RaikoError::Preflight(format!(
                "provider returned no Shasta tx-list parent block {parent_block_number}"
            )))
        },
        |block| Ok(Some(block)),
    )
}

fn shasta_fork_timestamp_for_chain_spec(chain_spec: &ChainSpec) -> RaikoResult<u64> {
    match chain_spec.hard_forks.get(&ForkId::Taiko(TaikoFork::Shasta)) {
        Some(ForkCondition::Timestamp(timestamp)) => Ok(*timestamp),
        Some(other) => Err(RaikoError::InvalidRequestConfig(format!(
            "unsupported Shasta fork condition for chain {}: {other:?}",
            chain_spec.name
        ))),
        None => Ok(0),
    }
}

fn preflight_parent_context(
    parent_block: &reth_ethereum_primitives::Block,
    manifest: &raiko2_protocol_shasta::TaikoManifest,
) -> ParentBlockContext {
    ParentBlockContext {
        timestamp: parent_block.header.timestamp,
        gas_limit: parent_block.header.gas_limit,
        block_number: parent_block.header.number,
        anchor_block_number: manifest
            .prover_data
            .last_anchor_block_number
            .unwrap_or_default(),
    }
}

fn encode_replay_tx_list(
    block: &reth_ethereum_primitives::Block,
    manifest_block: &BlockManifest,
) -> RaikoResult<Bytes> {
    let anchor_tx = block.body.transactions().next().ok_or_else(|| {
        RaikoError::Preflight(format!(
            "cannot build tx-list witness input: block {} has no anchor transaction",
            block.header.number
        ))
    })?;
    let mut encoded_txs = Vec::with_capacity(manifest_block.transactions.len() + 1);
    encoded_txs.push(encode_tx_for_rlp_list(anchor_tx));
    encoded_txs.extend(
        manifest_block
            .transactions
            .iter()
            .map(encode_tx_for_rlp_list),
    );

    let payload_length = encoded_txs.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(payload_length);
    RlpHeader {
        list: true,
        payload_length,
    }
    .encode(&mut out);
    for tx in encoded_txs {
        out.extend_from_slice(&tx);
    }
    Ok(out.into())
}

fn encode_tx_for_rlp_list(tx: &impl Encodable) -> Vec<u8> {
    let mut out = Vec::with_capacity(tx.length());
    tx.encode(&mut out);
    out
}

async fn fetch_preflight_proposal_block<P: Provider>(
    provider: &P,
    block_number: u64,
) -> RaikoResult<reth_ethereum_primitives::Block> {
    retry_shasta_preflight_operation("fetch shasta proposal block", || async {
        let requested = [block_number];
        let mut blocks = provider.batch_blocks(&requested).await?;
        validate_fetched_block_numbers(&requested, &blocks)?;
        blocks.pop().ok_or_else(|| {
            RaikoError::Preflight(format!(
                "provider returned no block for requested proposal block {block_number}"
            ))
        })
    })
    .await
}

fn validate_fetched_block_numbers(
    expected_block_numbers: &[u64],
    blocks: &[reth_ethereum_primitives::Block],
) -> RaikoResult<()> {
    if blocks.len() != expected_block_numbers.len() {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "provider returned {} blocks for {} requested block numbers",
            blocks.len(),
            expected_block_numbers.len()
        )));
    }
    for (index, (expected, block)) in expected_block_numbers.iter().zip(blocks).enumerate() {
        if block.header.number != *expected {
            return Err(RaikoError::Preflight(format!(
                "provider returned block {} for requested block {} at chunk index {index}",
                block.header.number, expected
            )));
        }
    }
    Ok(())
}

fn chain_spec_from_context(ctx: &ProofContext) -> RaikoResult<ChainSpec> {
    let chain_spec = host_l2_chain_spec_from_context(ctx)?;
    chain_spec.align_taiko_runtime_forks().map_err(|err| {
        RaikoError::InvalidRequestConfig(format!("failed to align Taiko runtime chain spec: {err}"))
    })
}

fn l1_chain_spec_from_context(ctx: &ProofContext) -> RaikoResult<ChainSpec> {
    if let Some(chain_spec) = &ctx.preflight.resolved_l1_chain_spec {
        if chain_spec.chain_id != ctx.request.l1_chain_id {
            return Err(RaikoError::InvalidRequestConfig(format!(
                "preflight l1 chain spec chain_id {} does not match request l1_chain_id {}",
                chain_spec.chain_id, ctx.request.l1_chain_id
            )));
        }
        return Ok(chain_spec.clone());
    }

    SupportedChainSpecs::default()
        .get_chain_spec_with_chain_id(ctx.request.l1_chain_id)
        .ok_or_else(|| {
            RaikoError::InvalidRequestConfig(format!(
                "unsupported l1_chain_id {} for Shasta preflight",
                ctx.request.l1_chain_id
            ))
        })
}

async fn resolve_shasta_proposal_event<P: Provider>(
    ctx: &ProofContext,
    provider: &P,
    chain_spec: &ChainSpec,
    blocks: &[reth_ethereum_primitives::Block],
) -> RaikoResult<ShastaEventData> {
    let l1_inclusion_block_number = ctx
        .request
        .shasta
        .map(|shasta| shasta.l1_inclusion_block_number)
        .ok_or_else(|| {
            RaikoError::InvalidRequestConfig(
                "request.shasta.l1_inclusion_block_number is required for Shasta preflight"
                    .to_string(),
            )
        })?;
    let proposal_block = blocks.first().ok_or_else(|| {
        RaikoError::Preflight("cannot resolve Shasta proposal event without blocks".to_string())
    })?;
    let l1_contract = chain_spec
        .get_fork_l1_contract_address_at(
            proposal_block.header.number,
            proposal_block.header.timestamp,
        )
        .map_err(|e| {
            RaikoError::InvalidRequestConfig(format!(
                "failed to resolve Shasta L1 contract address for block {} timestamp {}: {e}",
                proposal_block.header.number, proposal_block.header.timestamp
            ))
        })?;
    retry_shasta_preflight_operation("fetch shasta proposal event", || async {
        provider
            .shasta_proposal_event(
                l1_contract,
                l1_inclusion_block_number,
                ctx.request.proposal_id,
            )
            .await
    })
    .await
}

const fn proof_type_from_context(ctx: &ProofContext) -> ProofType {
    ctx.request.proof_type
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct AnchorCheckpoint {
    block_number: u64,
    block_hash: B256,
    state_root: B256,
}

fn decode_anchor_checkpoint(
    block: &reth_ethereum_primitives::Block,
) -> RaikoResult<AnchorCheckpoint> {
    let anchor_tx = block.body.transactions().next().ok_or_else(|| {
        RaikoError::Preflight(format!(
            "missing anchor transaction in block {}",
            block.header.number
        ))
    })?;
    let input = anchor_tx.input();
    if !input.starts_with(&anchorV4Call::SELECTOR) {
        return Err(RaikoError::Preflight(format!(
            "block {} first transaction is not anchorV4",
            block.header.number
        )));
    }

    // Use validate so non-canonical uint48 ABI padding is rejected (driver parity).
    let decoded = anchorV4Call::abi_decode_validate(input).map_err(|err| {
        RaikoError::Preflight(format!(
            "failed to decode anchorV4 calldata for block {}: {err}",
            block.header.number
        ))
    })?;

    Ok(AnchorCheckpoint {
        block_number: decoded._checkpoint.blockNumber.to::<u64>(),
        block_hash: decoded._checkpoint.blockHash,
        state_root: decoded._checkpoint.stateRoot,
    })
}

fn storage_word_as_b256(word: U256) -> B256 {
    B256::from(word.to_be_bytes::<32>())
}

fn parent_checkpoint_from_witness(
    chain_spec: &ChainSpec,
    first_witness: &StatelessInput,
    block_number: u64,
) -> RaikoResult<AnchorCheckpoint> {
    let checkpoint_store = chain_spec.checkpoint_store_contract.ok_or_else(|| {
        RaikoError::InvalidRequestConfig(
            "chain_spec.checkpoint_store_contract required for Shasta parent checkpoint validation"
                .to_string(),
        )
    })?;
    let (block_hash_slot, state_root_slot) = shasta_checkpoint_storage_slots(block_number);
    let block_hash = storage_word_as_b256(
        read_parent_storage_with_witness_resources(
            checkpoint_store,
            block_hash_slot,
            &first_witness.witness,
            &first_witness.witness.headers,
            &[],
        )
        .map_err(|err| {
            RaikoError::Preflight(format!(
                "failed to read parent CheckpointStore blockHash: {err}"
            ))
        })?,
    );
    let state_root = storage_word_as_b256(
        read_parent_storage_with_witness_resources(
            checkpoint_store,
            state_root_slot,
            &first_witness.witness,
            &first_witness.witness.headers,
            &[],
        )
        .map_err(|err| {
            RaikoError::Preflight(format!(
                "failed to read parent CheckpointStore stateRoot: {err}"
            ))
        })?,
    );
    if block_hash == B256::ZERO {
        return Err(RaikoError::Preflight(
            "parent CheckpointStore blockHash is zero".to_string(),
        ));
    }
    if state_root == B256::ZERO {
        return Err(RaikoError::Preflight(
            "parent CheckpointStore stateRoot is zero".to_string(),
        ));
    }

    Ok(AnchorCheckpoint {
        block_number,
        block_hash,
        state_root,
    })
}

fn validate_anchor_checkpoints_match_parent(
    checkpoints: &[AnchorCheckpoint],
    parent_checkpoint: &AnchorCheckpoint,
    label: &str,
) -> RaikoResult<()> {
    for checkpoint in checkpoints {
        if checkpoint != parent_checkpoint {
            return Err(RaikoError::Preflight(format!(
                "{label} ({}, {:?}, {:?}) does not match parent checkpoint ({}, {:?}, {:?})",
                checkpoint.block_number,
                checkpoint.block_hash,
                checkpoint.state_root,
                parent_checkpoint.block_number,
                parent_checkpoint.block_hash,
                parent_checkpoint.state_root
            )));
        }
    }
    Ok(())
}

async fn hydrate_stalled_shasta_origin_header<P: Provider>(
    provider: &P,
    origin_block_number: u64,
    origin_block_hash: B256,
    manifest: &mut raiko2_protocol_shasta::TaikoManifest,
) -> RaikoResult<()> {
    let origin_headers =
        retry_shasta_preflight_operation("fetch shasta origin l1 header", || async {
            provider.batch_l1_headers(&[origin_block_number]).await
        })
        .await?;
    if origin_headers.len() != 1 {
        return Err(RaikoError::Preflight(format!(
            "provider returned {} origin L1 headers for 1 requested block",
            origin_headers.len()
        )));
    }
    let origin_header = origin_headers.into_iter().next().ok_or_else(|| {
        RaikoError::Preflight("provider returned no origin L1 header".to_string())
    })?;
    if origin_header.number != origin_block_number {
        return Err(RaikoError::Preflight(format!(
            "origin L1 header number mismatch: expected {}, got {}",
            origin_block_number, origin_header.number
        )));
    }
    if origin_header.hash_slow() != origin_block_hash {
        return Err(RaikoError::Preflight(format!(
            "proposal origin block hash mismatch: expected {:?}, got {:?}",
            origin_block_hash,
            origin_header.hash_slow()
        )));
    }
    manifest.l1_header = origin_header;
    manifest.l1_ancestor_headers.clear();
    Ok(())
}

fn l1_header_anchor_checkpoints<'a>(
    anchor_checkpoints: &'a [AnchorCheckpoint],
    anchor_block_numbers: &[u64],
    source_spans: Option<&[AnchorSourceSpan]>,
    last_anchor_block_number: u64,
    origin_block_number: u64,
    chain_id: u64,
) -> RaikoResult<&'a [AnchorCheckpoint]> {
    let l1_header_anchor_start_index = if let Some(source_spans) = source_spans {
        validate_source_aware_anchor_progression(
            anchor_block_numbers,
            source_spans,
            last_anchor_block_number,
            origin_block_number,
            chain_id,
        )
        .map_err(RaikoError::Preflight)?
        .l1_header_anchor_start_index
    } else {
        validate_anchor_progression(
            anchor_block_numbers,
            last_anchor_block_number,
            origin_block_number,
            chain_id,
        )
        .map_err(RaikoError::Preflight)?;
        0
    };

    anchor_checkpoints
        .get(l1_header_anchor_start_index..)
        .ok_or_else(|| {
            RaikoError::Preflight(format!(
                "invalid Shasta anchor start index {l1_header_anchor_start_index}"
            ))
        })
}

async fn hydrate_shasta_l1_headers<P: Provider>(
    provider: &P,
    chain_id: u64,
    blocks: &[reth_ethereum_primitives::Block],
    manifest: &mut raiko2_protocol_shasta::TaikoManifest,
    source_spans: Option<&[AnchorSourceSpan]>,
) -> RaikoResult<()> {
    let proposal = &manifest.proposal_event.proposal;
    let origin_block_number = proposal.originBlockNumber.to::<u64>();
    if proposal.originBlockHash == B256::ZERO {
        return Err(RaikoError::InvalidRequestConfig(
            "shasta_proposal_event.proposal.originBlockHash is required".to_string(),
        ));
    }

    let anchor_checkpoints = blocks
        .iter()
        .map(decode_anchor_checkpoint)
        .collect::<RaikoResult<Vec<_>>>()?;
    let anchor_block_numbers = anchor_checkpoints
        .iter()
        .map(|checkpoint| checkpoint.block_number)
        .collect::<Vec<_>>();
    let last_anchor_block_number = manifest
        .prover_data
        .last_anchor_block_number
        .unwrap_or_default();
    let bypass_stalled_anchor_linkage = should_bypass_stalled_anchor_linkage(
        &anchor_block_numbers,
        last_anchor_block_number,
        origin_block_number,
        chain_id,
    );
    if bypass_stalled_anchor_linkage {
        return hydrate_stalled_shasta_origin_header(
            provider,
            origin_block_number,
            proposal.originBlockHash,
            manifest,
        )
        .await;
    }
    let header_anchor_checkpoints = l1_header_anchor_checkpoints(
        &anchor_checkpoints,
        &anchor_block_numbers,
        source_spans,
        last_anchor_block_number,
        origin_block_number,
        chain_id,
    )?;
    let min_anchor_block_number = header_anchor_checkpoints
        .iter()
        .map(|checkpoint| checkpoint.block_number)
        .min()
        .ok_or_else(|| {
            RaikoError::Preflight("cannot derive Shasta anchor checkpoints".to_string())
        })?;
    let first_required_header_block_number = min_anchor_block_number.max(last_anchor_block_number);
    let l1_block_numbers =
        (first_required_header_block_number..=origin_block_number).collect::<Vec<_>>();
    let l1_headers = retry_shasta_preflight_operation("fetch shasta l1 headers", || async {
        provider.batch_l1_headers(&l1_block_numbers).await
    })
    .await?;
    if l1_headers.len() != l1_block_numbers.len() {
        return Err(RaikoError::Preflight(format!(
            "provider returned {} L1 headers for {} requested block numbers",
            l1_headers.len(),
            l1_block_numbers.len()
        )));
    }

    validate_l1_headers(
        &l1_headers,
        &l1_block_numbers,
        header_anchor_checkpoints,
        proposal.originBlockHash,
    )?;
    let origin_header = l1_headers
        .last()
        .cloned()
        .ok_or_else(|| RaikoError::Preflight("missing Shasta origin L1 header".to_string()))?;
    if origin_header.number != origin_block_number {
        return Err(RaikoError::Preflight(format!(
            "proposal origin block number mismatch: expected {origin_block_number}, got {}",
            origin_header.number
        )));
    }

    manifest.l1_header = origin_header;
    manifest.l1_ancestor_headers = l1_headers;
    Ok(())
}

fn validate_l1_headers(
    headers: &[Header],
    expected_numbers: &[u64],
    anchor_checkpoints: &[AnchorCheckpoint],
    expected_origin_hash: B256,
) -> RaikoResult<()> {
    if headers.is_empty() {
        return Err(RaikoError::Preflight(
            "no L1 headers returned for Shasta linkage".to_string(),
        ));
    }

    let mut checkpoint_index = 0usize;
    let mut previous_hash = None;
    let mut last_hash = B256::ZERO;

    for (index, (header, expected_number)) in headers.iter().zip(expected_numbers).enumerate() {
        if header.number != *expected_number {
            return Err(RaikoError::Preflight(format!(
                "L1 header {index} number mismatch: expected {expected_number}, got {}",
                header.number
            )));
        }
        let header_hash = header.hash_slow();
        if let Some(previous_hash) = previous_hash
            && header.parent_hash != previous_hash
        {
            return Err(RaikoError::Preflight(format!(
                "L1 header chain broken at {} -> {}",
                expected_numbers[index - 1],
                header.number
            )));
        }

        while let Some(checkpoint) = anchor_checkpoints.get(checkpoint_index) {
            if checkpoint.block_number != header.number {
                break;
            }

            if checkpoint.block_hash != header_hash || checkpoint.state_root != header.state_root {
                return Err(RaikoError::Preflight(format!(
                    "anchor checkpoint ({}, {:?}, {:?}) not found in fetched L1 header chain",
                    checkpoint.block_number, checkpoint.block_hash, checkpoint.state_root
                )));
            }
            checkpoint_index += 1;
        }

        previous_hash = Some(header_hash);
        last_hash = header_hash;
    }

    if let Some(checkpoint) = anchor_checkpoints.get(checkpoint_index) {
        return Err(RaikoError::Preflight(format!(
            "anchor checkpoint ({}, {:?}, {:?}) not found in fetched L1 header chain",
            checkpoint.block_number, checkpoint.block_hash, checkpoint.state_root
        )));
    }

    if last_hash != expected_origin_hash {
        return Err(RaikoError::Preflight(format!(
            "proposal origin block hash mismatch: expected {expected_origin_hash:?}, got {last_hash:?}"
        )));
    }

    Ok(())
}

fn ensure_unzen_preflight_timestamp(
    chain_spec: &ChainSpec,
    block_no: u64,
    timestamp: u64,
) -> RaikoResult<()> {
    if !chain_spec
        .hard_forks
        .get(&ForkId::Taiko(TaikoFork::Unzen))
        .is_some_and(|fork| fork.active(block_no, timestamp))
    {
        return Err(RaikoError::Preflight(
            "only Unzen and later proposals and blocks are supported".to_string(),
        ));
    }
    Ok(())
}

fn ensure_unzen_preflight_blocks(
    chain_spec: &ChainSpec,
    blocks: &[reth_ethereum_primitives::Block],
) -> RaikoResult<()> {
    for block in blocks {
        ensure_unzen_preflight_timestamp(chain_spec, block.header.number, block.header.timestamp)?;
    }
    Ok(())
}

fn unzen_proposal_block_ceiling() -> usize {
    UNZEN_DERIVATION_SOURCE_MAX_BLOCKS
        .saturating_add(usize::from(MAX_FORCED_INCLUSIONS_PER_PROPOSAL))
}

fn max_blocks_for_sources(sources: &[DerivationSource]) -> usize {
    if sources.is_empty() {
        return UNZEN_DERIVATION_SOURCE_MAX_BLOCKS;
    }
    let forced_sources = sources
        .iter()
        .filter(|source| source.isForcedInclusion)
        .count();
    let normal_sources = sources.len().saturating_sub(forced_sources);
    // A forced inclusion derives one block. A normal source derives at most the per-source cap.
    forced_sources.saturating_add(normal_sources.saturating_mul(UNZEN_DERIVATION_SOURCE_MAX_BLOCKS))
}

fn validate_derivation_source_block_limit(
    block_count: usize,
    sources: &[DerivationSource],
    first_block_no: u64,
    proposal_timestamp: u64,
    chain_spec: &ChainSpec,
) -> RaikoResult<()> {
    ensure_unzen_preflight_timestamp(chain_spec, first_block_no, proposal_timestamp)?;
    let max_blocks = max_blocks_for_sources(sources);
    if block_count > max_blocks {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "request l2_block_range contains {block_count} blocks, max {max_blocks}"
        )));
    }
    Ok(())
}

fn extract_block_range(ctx: &ProofContext) -> RaikoResult<(Vec<u64>, u64)> {
    if let Some(range) = ctx.request.l2_block_range {
        if !range.is_valid() {
            return Err(RaikoError::InvalidRequestConfig(
                "request l2_block_range.start must be <= end".into(),
            ));
        }
        let block_count = range
            .end
            .checked_sub(range.start)
            .and_then(|count| count.checked_add(1))
            .ok_or_else(|| {
                RaikoError::InvalidRequestConfig(
                    "request l2_block_range contains too many blocks".into(),
                )
            })?;
        let max_blocks =
            u64::try_from(unzen_proposal_block_ceiling()).expect("proposal block ceiling fits u64");
        if block_count > max_blocks {
            return Err(RaikoError::InvalidRequestConfig(format!(
                "request l2_block_range contains {block_count} blocks, max {max_blocks}"
            )));
        }
        return Ok(((range.start..=range.end).collect(), ctx.request.proposal_id));
    }

    Err(RaikoError::InvalidRequestConfig(
        "request l2_block_range is required for Shasta preflight".into(),
    ))
}

fn validate_block_range(
    witnesses: &[StatelessInput],
    expected_proposal_id: u64,
) -> RaikoResult<()> {
    if witnesses.is_empty() {
        return Err(RaikoError::Preflight(
            "GuestInput has no witnesses to validate".to_string(),
        ));
    }
    for (idx, w) in witnesses.iter().enumerate() {
        let extradata = &w.block.header.extra_data;
        let pid = decode_proposal_id_from_extra_data(extradata).ok_or_else(|| {
            RaikoError::Preflight(format!(
                "witness {idx} extradata too short ({})",
                extradata.len()
            ))
        })?;
        if pid != expected_proposal_id {
            return Err(RaikoError::Preflight(format!(
                "witness {idx} proposal_id mismatch: expected {expected_proposal_id}, got {pid}"
            )));
        }
    }

    // Blocks must be contiguous.
    for pair in witnesses.windows(2).enumerate() {
        let (idx, window) = pair;
        let prev = window[0].block.header.number;
        let next = window[1].block.header.number;
        if next != prev + 1 {
            return Err(RaikoError::Preflight(format!(
                "witness blocks not contiguous at index {idx}: {prev} -> {next}"
            )));
        }
    }

    Ok(())
}

/// Validates a Shasta guest input with the same semantic checks used by the guest.
///
/// # Errors
///
/// Returns an error when the input is empty, has inconsistent witness chain specs, or fails guest
/// proposal validation.
pub fn validate_shasta_guest_input(input: &GuestInput) -> RaikoResult<()> {
    let Some(first_input) = input.witnesses.first() else {
        return Err(RaikoError::Preflight(
            "GuestInput has no witnesses to validate".to_string(),
        ));
    };

    validate_shasta_guest_input_with_chain_spec(input, &first_input.chain_spec)
}

fn validate_shasta_guest_input_with_chain_spec(
    input: &GuestInput,
    chain_spec: &ChainSpec,
) -> RaikoResult<()> {
    if input.witnesses.is_empty() {
        return Err(RaikoError::Preflight(
            "GuestInput has no witnesses to validate".to_string(),
        ));
    }

    for (index, stateless_input) in input.witnesses.iter().enumerate() {
        if stateless_input.chain_spec.chain_id != chain_spec.chain_id {
            return Err(RaikoError::Preflight(format!(
                "witness {index} chain_id mismatch: expected {}, got {}",
                chain_spec.chain_id, stateless_input.chain_spec.chain_id
            )));
        }

        if stateless_input.chain_spec.is_taiko != chain_spec.is_taiko {
            return Err(RaikoError::Preflight(format!(
                "witness {index} is_taiko mismatch: expected {}, got {}",
                chain_spec.is_taiko, stateless_input.chain_spec.is_taiko
            )));
        }
    }

    catch_unwind(AssertUnwindSafe(|| prove_shasta_proposal(input)))
        .map_err(|panic| {
            let reason = if let Some(message) = panic.downcast_ref::<&str>() {
                (*message).to_string()
            } else if let Some(message) = panic.downcast_ref::<String>() {
                message.clone()
            } else {
                "unknown panic".to_string()
            };
            RaikoError::Preflight(format!("guest semantic validation panicked: {reason}"))
        })?
        .map(|_| ())
        .map_err(|error| {
            RaikoError::Preflight(format!("guest semantic validation failed: {error:#}"))
        })
}

pub(crate) fn validate_materialized_carry(
    input: &GuestInput,
    proof_type: ProofType,
    chain_spec: &ChainSpec,
) -> RaikoResult<()> {
    let expected =
        build_proof_carry_data_with_chain_spec(input, proof_type, chain_spec).map_err(|err| {
            RaikoError::InvalidRequestConfig(format!(
                "failed to build expected Shasta proof carry data: {err}"
            ))
        })?;
    if input.proof_carry_data != expected {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "proof_carry_data mismatch for proof_type {proof_type}: expected chain_id={} verifier={:?} proposal_id={}, got chain_id={} verifier={:?} proposal_id={}",
            expected.chain_id,
            expected.verifier,
            expected.transition_input.proposal_id,
            input.proof_carry_data.chain_id,
            input.proof_carry_data.verifier,
            input.proof_carry_data.transition_input.proposal_id
        )));
    }

    Ok(())
}

pub(crate) fn validate_canonical_preflight(
    core: &CanonicalShastaPreflightV1,
    key: &CanonicalPreflightKeyV1,
    chain_spec: &ChainSpec,
) -> RaikoResult<()> {
    validate_canonical_preflight_key_binding(core, key, chain_spec)?;
    let checkpoint = key
        .checkpoint
        .map(|checkpoint| {
            let block_number = checkpoint.block_number.try_into().map_err(|_| {
                RaikoError::InvalidRequestConfig(
                    "checkpoint.block_number does not fit in uint48".to_string(),
                )
            })?;
            Ok::<_, RaikoError>(raiko2_protocol_shasta::shasta::Checkpoint {
                blockNumber: block_number,
                blockHash: checkpoint.block_hash,
                stateRoot: checkpoint.state_root,
            })
        })
        .transpose()?;
    let mut input = GuestInput {
        taiko: raiko2_protocol_shasta::TaikoManifest {
            proposal_id: core.manifest.proposal_id,
            l1_header: core.manifest.l1_header.clone(),
            proposal_event: core.manifest.proposal_event.clone(),
            chain_spec: ManifestChainSpec {
                name: chain_spec.name.clone(),
                chain_id: chain_spec.chain_id,
                is_taiko: chain_spec.is_taiko,
            },
            prover_data: raiko2_protocol_shasta::TaikoProverData {
                checkpoint,
                last_anchor_block_number: Some(key.last_anchor_block_number),
                ..Default::default()
            },
            blob_proof_type: core.manifest.blob_proof_type,
            data_sources: core.manifest.data_sources.clone(),
            l1_ancestor_headers: core.manifest.l1_ancestor_headers.clone(),
        },
        witnesses: core
            .witnesses
            .iter()
            .map(|witness| StatelessInput {
                block: witness.block.clone(),
                chain_spec: chain_spec.clone(),
                witness: witness.witness.clone(),
                accounts: witness.accounts.clone(),
            })
            .collect(),
        proof_carry_data: raiko2_protocol_shasta::shasta::ProofCarryData::default(),
        proposal_ancestor_headers: core.proposal_ancestor_headers.clone(),
        proposal_state_nodes: core.proposal_state_nodes.clone(),
    };
    input.proof_carry_data = build_verifier_neutral_canonical_carry(&input, chain_spec)?;
    validate_materialized_canonical_data(&input, chain_spec)
}

fn build_verifier_neutral_canonical_carry(
    input: &GuestInput,
    chain_spec: &ChainSpec,
) -> RaikoResult<ProofCarryData> {
    let first_witness = input.witnesses.first().ok_or_else(|| {
        RaikoError::InvalidRequestConfig(
            "cannot build canonical Shasta carry data without witnesses".to_string(),
        )
    })?;
    let last_witness = input.witnesses.last().ok_or_else(|| {
        RaikoError::InvalidRequestConfig(
            "cannot build canonical Shasta carry data without witnesses".to_string(),
        )
    })?;
    if chain_spec.chain_id == 0 {
        return Err(RaikoError::InvalidRequestConfig(
            "trusted chain_spec.chain_id must be non-zero".to_string(),
        ));
    }

    let proposal = &input.taiko.proposal_event.proposal;
    let proposal_event_id = proposal.id.to::<u64>();
    if input.taiko.proposal_id > SHASTA_PROPOSAL_ID_MAX {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "proposal_id does not fit in uint48: {}",
            input.taiko.proposal_id
        )));
    }
    if input.taiko.proposal_id != proposal_event_id {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "proposal_id mismatch: expected {proposal_event_id}, got {}",
            input.taiko.proposal_id
        )));
    }

    let checkpoint = raiko2_protocol_shasta::shasta::Checkpoint {
        blockNumber: last_witness.block.header.number.try_into().map_err(|_| {
            RaikoError::InvalidRequestConfig(
                "last witness block number does not fit in uint48".to_string(),
            )
        })?,
        blockHash: last_witness.block.header.hash_slow(),
        stateRoot: last_witness.block.header.state_root,
    };
    if let Some(expected_checkpoint) = input.taiko.prover_data.checkpoint.as_ref()
        && expected_checkpoint != &checkpoint
    {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "prover checkpoint mismatch: expected {expected_checkpoint:?}, got {checkpoint:?}"
        )));
    }

    Ok(ProofCarryData {
        chain_id: chain_spec.chain_id,
        // The canonical cache is lane-neutral. Materialization resolves and validates the
        // verifier for the requested proof lane before proving.
        verifier: Address::ZERO,
        transition_input: TransitionInputData {
            proposal_id: input.taiko.proposal_id,
            proposal_hash: raiko2_protocol_shasta::libhash::hash_proposal(proposal),
            parent_proposal_hash: proposal.parentProposalHash,
            parent_block_hash: first_witness.block.header.parent_hash,
            actual_prover: input.taiko.prover_data.actual_prover,
            transition: ShastaTransitionInput {
                proposer: proposal.proposer,
                timestamp: proposal.timestamp.to::<u64>(),
            },
            checkpoint,
        },
    })
}

fn validate_canonical_preflight_key_binding(
    core: &CanonicalShastaPreflightV1,
    key: &CanonicalPreflightKeyV1,
    chain_spec: &ChainSpec,
) -> RaikoResult<()> {
    if key.schema != CANONICAL_PREFLIGHT_SCHEMA_V1 {
        return Err(RaikoError::Preflight(format!(
            "unsupported canonical preflight schema {}",
            key.schema
        )));
    }
    if key.l2_chain_id != chain_spec.chain_id {
        return Err(RaikoError::Preflight(format!(
            "canonical preflight L2 chain mismatch: key={} trusted={}",
            key.l2_chain_id, chain_spec.chain_id
        )));
    }
    if core.manifest.proposal_id != key.proposal_id {
        return Err(RaikoError::Preflight(format!(
            "canonical preflight proposal mismatch: key={} core={}",
            key.proposal_id, core.manifest.proposal_id
        )));
    }
    if core.manifest.blob_proof_type != key.blob_proof_type {
        return Err(RaikoError::Preflight(format!(
            "canonical preflight blob proof type mismatch: key={:?} core={:?}",
            key.blob_proof_type, core.manifest.blob_proof_type
        )));
    }
    let event_digest = proposal_event_digest(&core.manifest.proposal_event)
        .map_err(|error| RaikoError::Serialization(error.to_string()))?;
    if event_digest != key.proposal_event_digest {
        return Err(RaikoError::Preflight(
            "canonical preflight proposal event digest mismatch".to_string(),
        ));
    }
    let first_block = core
        .witnesses
        .first()
        .ok_or_else(|| RaikoError::Preflight("canonical preflight has no witnesses".to_string()))?;
    let last_block = core.witnesses.last().expect("first witness was checked");
    if first_block.block.header.number != key.l2_block_range.start
        || last_block.block.header.number != key.l2_block_range.end
    {
        return Err(RaikoError::Preflight(format!(
            "canonical preflight range mismatch: key={}..{} core={}..{}",
            key.l2_block_range.start,
            key.l2_block_range.end,
            first_block.block.header.number,
            last_block.block.header.number
        )));
    }
    let expected_count = key
        .l2_block_range
        .end
        .checked_sub(key.l2_block_range.start)
        .and_then(|count| count.checked_add(1))
        .and_then(|count| usize::try_from(count).ok())
        .ok_or_else(|| {
            RaikoError::Preflight("canonical preflight range is too large".to_string())
        })?;
    if core.witnesses.len() != expected_count {
        return Err(RaikoError::Preflight(format!(
            "canonical preflight witness count mismatch: expected {expected_count}, got {}",
            core.witnesses.len()
        )));
    }
    Ok(())
}

fn validate_materialized_canonical_data(
    input: &GuestInput,
    chain_spec: &ChainSpec,
) -> RaikoResult<()> {
    let event_proposal_id = input.taiko.proposal_event.proposal.id.to::<u64>();
    if input.taiko.proposal_id != event_proposal_id {
        return Err(RaikoError::Preflight(format!(
            "manifest proposal_id mismatch: expected {event_proposal_id}, got {}",
            input.taiko.proposal_id
        )));
    }

    validate_block_range(&input.witnesses, event_proposal_id)?;
    let first_block = input
        .witnesses
        .first()
        .expect("validate_block_range rejects empty witnesses");
    validate_derivation_source_block_limit(
        input.witnesses.len(),
        &input.taiko.proposal_event.proposal.sources,
        first_block.block.header.number,
        input.taiko.proposal_event.proposal.timestamp.to::<u64>(),
        chain_spec,
    )?;
    verify_proposal_mode_blob_usage(input)
        .map_err(|err| RaikoError::Preflight(format!("proposal blob usage invalid: {err}")))?;
    validate_shasta_guest_input_with_chain_spec(input, chain_spec)
}

impl<Pr, Bk, Pv> Validation for ShastaSpec<Pr, Bk, Pv>
where
    Pr: Send + Sync,
    Bk: ProverBackend,
    Pv: Provider,
{
    type Input = GuestInput;

    fn validate(&self, ctx: &ProofContext, input: &GuestInput) -> RaikoResult<()> {
        let chain_spec = chain_spec_from_context(ctx)?;
        let proof_type = proof_type_from_context(ctx);
        validate_materialized_carry(input, proof_type, &chain_spec)?;
        validate_materialized_canonical_data(input, &chain_spec)
    }
}

impl<Pr, Bk, Pv> PipelineSpec for ShastaSpec<Pr, Bk, Pv>
where
    Pr: Send + Sync,
    Bk: ProverBackend,
    Pv: Provider,
{
    type GuestInput = GuestInput;
    type Preflight = Self;
    type Validation = Self;
    type ManifestBuilder = ShastaManifestBuilder;
    type Prover = Pr;
    type Backend = Bk;
    type Provider = Pv;

    fn pipeline_key(&self) -> PipelineKey {
        self.pipeline_key
    }

    fn prover(&self) -> &Self::Prover {
        &self.prover
    }

    fn backend(&self) -> &Self::Backend {
        &self.backend
    }

    fn provider(&self) -> &Self::Provider {
        &self.provider
    }

    fn preflight(&self) -> &Self::Preflight {
        self
    }

    fn validation(&self) -> &Self::Validation {
        self
    }

    fn manifest_builder(&self) -> &Self::ManifestBuilder {
        &self.manifest_builder
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AnchorCheckpoint, AnchorSourceSpan, AnchorV4Checkpoint, CANONICAL_PREFLIGHT_SCHEMA_V1,
        CanonicalPreflightKeyV1, Preflight, ShastaSpec, TAIKO_GOLDEN_TOUCH_ADDRESS, anchorV4Call,
        canonical_preflight_locator_key, canonicalize_guest_input, has_internal_manifest_override,
        materialize_guest_input, proposal_event_digest, validate_canonical_preflight,
        validate_l1_headers, validate_materialized_carry,
    };
    use alethia_reth_chainspec::{
        TAIKO_HOODI, TAIKO_MAINNET,
        hardfork::{TaikoHardfork as AlethiaTaikoHardfork, TaikoHardforks as _},
    };
    use alloy_consensus::{Header, SignableTransaction, TxEip1559, transaction::SignerRecoverable};
    use alloy_eips::eip4844::{BYTES_PER_BLOB, Blob};
    use alloy_hardforks::ForkCondition as AlethiaForkCondition;
    use alloy_primitives::{
        Address, B256, Bytes, KECCAK256_EMPTY, Signature, TxKind, U256, keccak256, map::AddressMap,
    };
    use alloy_sol_types::SolCall;
    use alloy_trie::TrieAccount;
    use raiko2_primitives::{
        ChainSpec, ExecutionWitness, L2BlockRange, ProofContext, ProofRequest, ProofType,
        ProverConfig, RaikoError, RaikoResult, ShastaRequest, StatelessInput, SupportedChainSpecs,
        WitnessHeader, WitnessStateNode,
        chain_spec::{ForkCondition, ForkId, TaikoFork},
        shasta_checkpoint_storage_slots, storage_slot_key,
    };
    use raiko2_primitives_shasta::GuestInput;
    use raiko2_protocol::{BlobProofType, InputDataSource};
    use raiko2_protocol_shasta::shasta::{
        BlobCoder, BlobSlice, DerivationSource, ShastaEventData,
        manifest::{BlockManifest, DerivationSourceManifest},
    };
    use raiko2_provider::{Provider, StorageProofTargets};
    use risc0_ethereum_trie::Trie;
    use std::{
        collections::BTreeMap,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use crate::{NativeBackend, PipelineKey};

    fn canonical_key_for_core(
        core: &super::CanonicalShastaPreflightV1,
        chain_spec: &ChainSpec,
    ) -> CanonicalPreflightKeyV1 {
        let first = core.witnesses.first().expect("canonical witness");
        let last = core.witnesses.last().expect("canonical witness");
        CanonicalPreflightKeyV1 {
            schema: CANONICAL_PREFLIGHT_SCHEMA_V1,
            blob_proof_type: core.manifest.blob_proof_type,
            l1_chain_id: 32_382,
            l2_chain_id: chain_spec.chain_id,
            proposal_id: core.manifest.proposal_id,
            l2_block_range: L2BlockRange {
                start: first.block.header.number,
                end: last.block.header.number,
            },
            l1_inclusion_block_number: 77,
            last_anchor_block_number: 0,
            checkpoint: None,
            l1_inclusion_hash: B256::repeat_byte(0x33),
            proposal_event_digest: proposal_event_digest(&core.manifest.proposal_event)
                .expect("proposal event digest"),
            chain_rules_fingerprint: B256::repeat_byte(0x55),
        }
    }

    #[derive(Clone)]
    struct TestProvider {
        block: reth_ethereum_primitives::Block,
        blocks: Vec<reth_ethereum_primitives::Block>,
        parent_block: reth_ethereum_primitives::Block,
        proposal_event: ShastaEventData,
        l1_headers: Vec<Header>,
        data_sources: Vec<InputDataSource>,
        witnesses: Arc<Mutex<Vec<ExecutionWitness>>>,
        witness_failures: Arc<AtomicUsize>,
        witness_calls: Arc<AtomicUsize>,
        tx_list_witness_supported: bool,
        tx_list_witness_rejects_size: bool,
        tx_list_witness_calls: Arc<AtomicUsize>,
        tx_list_witness_inputs: Arc<Mutex<Vec<Bytes>>>,
        account_inputs: Arc<Mutex<Vec<Vec<Address>>>>,
        storage_proof_inputs: Arc<Mutex<StorageProofTargets>>,
        storage_witness_nodes: Arc<Mutex<Vec<Vec<WitnessStateNode>>>>,
    }

    impl TestProvider {
        fn configured_witnesses(&self, count: usize) -> Vec<ExecutionWitness> {
            let witnesses = self.witnesses.lock().expect("witnesses lock").clone();
            if witnesses.is_empty() {
                vec![ExecutionWitness::default(); count]
            } else {
                witnesses
            }
        }
    }

    #[async_trait::async_trait]
    impl Provider for TestProvider {
        async fn batch_blocks(
            &self,
            blocks: &[u64],
        ) -> RaikoResult<Vec<reth_ethereum_primitives::Block>> {
            Ok(blocks
                .iter()
                .map(|block_number| {
                    if *block_number == self.parent_block.header.number {
                        self.parent_block.clone()
                    } else if let Some(block) = self
                        .blocks
                        .iter()
                        .find(|block| block.header.number == *block_number)
                    {
                        block.clone()
                    } else {
                        self.block.clone()
                    }
                })
                .collect())
        }

        async fn batch_accounts(
            &self,
            _blocks: &[u64],
            accounts: &[Vec<Address>],
        ) -> RaikoResult<Vec<AddressMap<TrieAccount>>> {
            *self.account_inputs.lock().expect("account inputs lock") = accounts.to_vec();
            Ok(vec![AddressMap::default(); accounts.len()])
        }

        async fn batch_storage_proof_witnesses(
            &self,
            _blocks: &[u64],
            targets: &StorageProofTargets,
        ) -> RaikoResult<Vec<Vec<WitnessStateNode>>> {
            *self
                .storage_proof_inputs
                .lock()
                .expect("storage proof inputs lock") = targets.clone();
            Ok(self
                .storage_witness_nodes
                .lock()
                .expect("storage witness nodes lock")
                .clone())
        }

        async fn batch_witnesses(&self, _blocks: &[u64]) -> RaikoResult<Vec<ExecutionWitness>> {
            self.witness_calls.fetch_add(1, Ordering::SeqCst);
            if self
                .witness_failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    (remaining > 0).then(|| remaining - 1)
                })
                .is_ok()
            {
                return Err(RaikoError::RPC("transient witness rpc error".to_string()));
            }
            Ok(self.configured_witnesses(_blocks.len()))
        }

        async fn batch_witnesses_with_tx_lists(
            &self,
            _blocks: &[u64],
            tx_lists: &[Bytes],
        ) -> RaikoResult<Vec<ExecutionWitness>> {
            self.tx_list_witness_calls.fetch_add(1, Ordering::SeqCst);
            if !self.tx_list_witness_supported {
                return Err(RaikoError::FeatureNotSupportedError(
                    "provider does not support tx-list execution witnesses".to_string(),
                ));
            }
            if self.tx_list_witness_rejects_size {
                return Err(RaikoError::RPC(
                    "debug_executionWitnessForTxList failed for block 1: tx list size 16777217 exceeds raw limit 16777216"
                        .to_string(),
                ));
            }
            *self
                .tx_list_witness_inputs
                .lock()
                .expect("tx list witness inputs lock") = tx_lists.to_vec();
            Ok(self.configured_witnesses(tx_lists.len()))
        }

        async fn batch_l1_headers(&self, blocks: &[u64]) -> RaikoResult<Vec<Header>> {
            blocks
                .iter()
                .map(|block_number| {
                    self.l1_headers
                        .iter()
                        .find(|header| header.number == *block_number)
                        .cloned()
                        .ok_or_else(|| {
                            RaikoError::RPC(format!("missing L1 header for block {block_number}"))
                        })
                })
                .collect()
        }

        async fn shasta_proposal_event(
            &self,
            _l1_contract: Address,
            _l1_inclusion_block_number: u64,
            _proposal_id: u64,
        ) -> RaikoResult<ShastaEventData> {
            Ok(self.proposal_event.clone())
        }

        async fn shasta_data_sources(
            &self,
            _l1_chain_spec: &raiko2_primitives::ChainSpec,
            _proposal_event: &ShastaEventData,
            _blob_proof_type: BlobProofType,
        ) -> RaikoResult<Vec<InputDataSource>> {
            Ok(self.data_sources.clone())
        }
    }

    fn shasta_extra_data(proposal_id: u64) -> Bytes {
        let proposal_id_bytes = proposal_id.to_be_bytes();
        vec![
            0,
            proposal_id_bytes[2],
            proposal_id_bytes[3],
            proposal_id_bytes[4],
            proposal_id_bytes[5],
            proposal_id_bytes[6],
            proposal_id_bytes[7],
        ]
        .into()
    }

    fn anchor_tx(checkpoint: &AnchorV4Checkpoint) -> reth_ethereum_primitives::TransactionSigned {
        TxEip1559 {
            chain_id: 167_013,
            nonce: 0,
            gas_limit: 1_000_000,
            max_fee_per_gas: 1,
            max_priority_fee_per_gas: 0,
            to: TxKind::Call(Address::ZERO),
            value: U256::ZERO,
            access_list: Vec::default().into(),
            input: anchorV4Call {
                _checkpoint: checkpoint.clone(),
            }
            .abi_encode()
            .into(),
        }
        .into_signed(Signature::test_signature())
        .into()
    }

    fn sample_derived_tx() -> reth_ethereum_primitives::TransactionSigned {
        TxEip1559 {
            chain_id: 167_013,
            nonce: 1,
            gas_limit: 21_000,
            max_fee_per_gas: 1,
            max_priority_fee_per_gas: 0,
            to: TxKind::Call(Address::from([0x44; 20])),
            value: U256::from(1),
            access_list: Vec::default().into(),
            input: Bytes::new(),
        }
        .into_signed(Signature::test_signature())
        .into()
    }

    fn sample_unrecoverable_tx() -> reth_ethereum_primitives::TransactionSigned {
        TxEip1559 {
            chain_id: 167_013,
            nonce: 1,
            gas_limit: 21_000,
            max_fee_per_gas: 1,
            max_priority_fee_per_gas: 0,
            to: TxKind::Call(Address::from([0x55; 20])),
            value: U256::ZERO,
            access_list: Vec::default().into(),
            input: Bytes::new(),
        }
        .into_signed(Signature::new(U256::ZERO, U256::ZERO, false))
        .into()
    }

    fn sample_l1_header(number: u64, state_root: B256) -> Header {
        Header {
            number,
            parent_hash: B256::from([0xAA; 32]),
            state_root,
            timestamp: 777,
            ..Default::default()
        }
    }

    fn sample_l1_header_chain(start: u64, end: u64) -> Vec<Header> {
        let mut parent_hash = None;
        (start..=end)
            .map(|number| {
                let number_byte = u8::try_from(number).expect("fixture header number fits in byte");
                let mut header = sample_l1_header(number, B256::from([number_byte; 32]));
                if let Some(hash) = parent_hash {
                    header.parent_hash = hash;
                }
                parent_hash = Some(header.hash_slow());
                header
            })
            .collect()
    }

    fn sample_block(
        proposal_id: u64,
        anchor_block_number: u64,
        anchor_block_hash: B256,
        anchor_state_root: B256,
    ) -> reth_ethereum_primitives::Block {
        let mut block = reth_ethereum_primitives::Block::default();
        block.header.number = 1;
        block.header.timestamp = u64::MAX / 2;
        block.header.extra_data = shasta_extra_data(proposal_id);
        block.body.transactions.push(anchor_tx(&AnchorV4Checkpoint {
            blockNumber: anchor_block_number.try_into().expect("fits in uint48"),
            blockHash: anchor_block_hash,
            stateRoot: anchor_state_root,
        }));
        block
    }

    fn parent_checkpoint_state_witness(
        checkpoint_store: Address,
        checkpoint: AnchorCheckpoint,
    ) -> (B256, Vec<WitnessStateNode>) {
        let (block_hash_slot, state_root_slot) =
            shasta_checkpoint_storage_slots(checkpoint.block_number);
        let mut checkpoint_storage_trie = Trie::default();
        checkpoint_storage_trie.insert(
            keccak256(B256::from(block_hash_slot.to_be_bytes::<32>())),
            alloy_rlp::encode(U256::from_be_slice(checkpoint.block_hash.as_slice())),
        );
        checkpoint_storage_trie.insert(
            keccak256(B256::from(state_root_slot.to_be_bytes::<32>())),
            alloy_rlp::encode(U256::from_be_slice(checkpoint.state_root.as_slice())),
        );

        let mut state_trie = Trie::default();
        state_trie.insert(
            keccak256(checkpoint_store),
            alloy_rlp::encode(TrieAccount {
                nonce: 0,
                balance: U256::ZERO,
                storage_root: checkpoint_storage_trie.hash_slow(),
                code_hash: KECCAK256_EMPTY,
            }),
        );

        let state_root = state_trie.hash_slow();
        let state_nodes = state_trie
            .rlp_nodes()
            .into_iter()
            .chain(checkpoint_storage_trie.rlp_nodes())
            .map(WitnessStateNode::from_bytes)
            .collect();
        (
            state_root,
            ExecutionWitness::canonicalize_state_nodes(state_nodes),
        )
    }

    fn stateless_input_with_parent_checkpoint(
        chain_spec: &ChainSpec,
        checkpoint: AnchorCheckpoint,
    ) -> StatelessInput {
        let checkpoint_store = chain_spec
            .checkpoint_store_contract
            .expect("checkpoint store");
        let (parent_state_root, _) = parent_checkpoint_state_witness(checkpoint_store, checkpoint);
        let parent_header = Header {
            state_root: parent_state_root,
            ..Default::default()
        };
        StatelessInput {
            chain_spec: chain_spec.clone(),
            witness: ExecutionWitness {
                headers: vec![WitnessHeader::from_header(parent_header)],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn sample_context(
        proposal_id: u64,
        l1_inclusion_block_number: u64,
        last_anchor_block_number: u64,
    ) -> ProofContext {
        let request = ProofRequest {
            l1_chain_id: 560_048,
            l2_chain_id: 167_013,
            proposal_id,
            l2_block_range: Some(L2BlockRange { start: 1, end: 1 }),
            shasta: Some(ShastaRequest {
                l1_inclusion_block_number,
                last_anchor_block_number,
                checkpoint: None,
            }),
            proof_type: ProofType::Native,
            ..Default::default()
        };
        ProofContext::new(request, ProverConfig::default())
    }

    #[test]
    fn canonical_locator_key_ignores_lane_and_request_presentation() {
        let ctx = sample_context(42, 11, 9);
        let l1_spec = super::l1_chain_spec_from_context(&ctx).expect("L1 chain spec");
        let l2_spec = super::chain_spec_from_context(&ctx).expect("L2 chain spec");
        let expected =
            canonical_preflight_locator_key(&ctx, &l1_spec, &l2_spec).expect("locator key");

        let mut changed_ctx = ctx.clone();
        changed_ctx.request.proof_type = ProofType::SgxGeth;
        changed_ctx.request.prover = Some(Address::repeat_byte(0x71).to_string());
        changed_ctx.request.graffiti = Some(B256::repeat_byte(0x72).to_string());
        let mut changed_l2_spec = l2_spec.clone();
        changed_l2_spec.name = "renamed".to_string();
        changed_l2_spec.rpc = "https://replacement.example.invalid".to_string();
        changed_l2_spec.beacon_rpc = Some("https://beacon.example.invalid".to_string());
        for verifiers in changed_l2_spec.verifier_address_forks.values_mut() {
            verifiers.insert(ProofType::SgxGeth, Some(Address::repeat_byte(0x73)));
        }

        assert_eq!(
            canonical_preflight_locator_key(&changed_ctx, &l1_spec, &changed_l2_spec)
                .expect("changed locator key"),
            expected
        );
    }

    #[test]
    fn internal_manifest_overrides_bypass_shared_cache() {
        for key in super::INTERNAL_MANIFEST_OVERRIDE_KEYS {
            let mut ctx = sample_context(42, 11, 9);
            ctx.config = serde_json::Value::Object(
                [(key.to_string(), serde_json::Value::Bool(true))]
                    .into_iter()
                    .collect(),
            );
            assert!(
                has_internal_manifest_override(&ctx),
                "override key {key} did not bypass the shared cache"
            );
        }
    }

    fn guest_input_for_proof_carry(chain_spec: ChainSpec) -> GuestInput {
        let mut input = GuestInput::default();
        input.taiko.proposal_id = 7;
        input.taiko.proposal_event.proposal.id = 7u64.try_into().expect("fits in uint48");
        input.taiko.prover_data.actual_prover = Address::from([0x11; 20]);
        input.taiko.proposal_event.proposal.proposer = Address::from([0x22; 20]);
        input.taiko.proposal_event.proposal.timestamp = 1_800_000_000u64
            .try_into()
            .expect("timestamp fits in uint48");
        input.taiko.proposal_event.proposal.parentProposalHash = B256::from([0x33; 32]);

        let mut witness = StatelessInput {
            chain_spec,
            ..Default::default()
        };
        witness.block.header.number = 42;
        witness.block.header.timestamp = u64::MAX / 2;
        witness.block.header.parent_hash = B256::from([0x44; 32]);
        witness.block.header.state_root = B256::from([0x55; 32]);
        input.witnesses.push(witness);
        input
    }

    fn alethia_mainnet_shasta_timestamp() -> u64 {
        match TAIKO_MAINNET.taiko_fork_activation(AlethiaTaikoHardfork::Shasta) {
            AlethiaForkCondition::Timestamp(timestamp) => timestamp,
            condition => panic!("expected mainnet Shasta timestamp fork, got {condition:?}"),
        }
    }

    fn alethia_mainnet_unzen_timestamp() -> u64 {
        match TAIKO_MAINNET.taiko_fork_activation(AlethiaTaikoHardfork::Unzen) {
            AlethiaForkCondition::Timestamp(timestamp) => timestamp,
            condition => panic!("expected mainnet Unzen timestamp fork, got {condition:?}"),
        }
    }

    fn alethia_hoodi_unzen_timestamp() -> u64 {
        match TAIKO_HOODI.taiko_fork_activation(AlethiaTaikoHardfork::Unzen) {
            AlethiaForkCondition::Timestamp(timestamp) => timestamp,
            condition => panic!("expected Hoodi Unzen timestamp fork, got {condition:?}"),
        }
    }

    #[test]
    fn chain_spec_from_context_uses_current_aligned_chain_spec() {
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.l2_chain_id = 167_000;
        let spec = super::chain_spec_from_context(&ctx).expect("chain spec");

        assert_eq!(
            spec.hard_forks.get(&ForkId::Taiko(TaikoFork::Shasta)),
            Some(&ForkCondition::Timestamp(alethia_mainnet_shasta_timestamp()))
        );
        assert!(
            spec.verifier_address_forks
                .values()
                .any(|verifiers| verifiers.contains_key(&ProofType::SgxGeth))
        );
    }

    #[test]
    fn chain_spec_from_context_uses_resolved_l2_overlay() {
        let mut ctx = sample_context(42, 11, 9);
        let mut spec = SupportedChainSpecs::default()
            .get_chain_spec("taiko_dev")
            .expect("known devnet chain spec");
        let custom_verifier = Address::repeat_byte(0x42);
        spec.verifier_address_forks
            .get_mut(&ForkId::Taiko(TaikoFork::Shasta))
            .expect("devnet Shasta verifiers")
            .insert(ProofType::Sgx, Some(custom_verifier));
        ctx.request.l2_chain_id = spec.chain_id;
        ctx.preflight.resolved_l2_chain_spec = Some(spec);

        let resolved = super::chain_spec_from_context(&ctx).expect("chain spec");

        assert_eq!(
            resolved
                .get_fork_verifier_address(0, 0, ProofType::Sgx)
                .expect("resolved verifier"),
            custom_verifier
        );
        assert_eq!(
            resolved.hard_forks.get(&ForkId::Taiko(TaikoFork::Unzen)),
            Some(&ForkCondition::Timestamp(0))
        );
    }

    #[test]
    fn chain_spec_from_context_rejects_mismatched_l2_overlay() {
        let mut ctx = sample_context(42, 11, 9);
        let mut spec = SupportedChainSpecs::default()
            .get_chain_spec("taiko_dev")
            .expect("known devnet chain spec");
        spec.chain_id += 1;
        ctx.preflight.resolved_l2_chain_spec = Some(spec);

        let err = super::chain_spec_from_context(&ctx).expect_err("chain id mismatch");

        assert!(matches!(err, RaikoError::InvalidRequestConfig(_)));
    }

    #[test]
    fn l1_chain_spec_from_context_uses_preflight_override() {
        let mut ctx = sample_context(42, 11, 9);
        let mut l1_spec = SupportedChainSpecs::default()
            .get_chain_spec_with_chain_id(ctx.request.l1_chain_id)
            .expect("known l1 chain");
        l1_spec.beacon_rpc = Some("https://override.example/beacon".to_string());
        ctx.preflight.resolved_l1_chain_spec = Some(l1_spec.clone());

        let resolved = super::l1_chain_spec_from_context(&ctx).expect("l1 chain spec");

        assert_eq!(resolved.chain_id, l1_spec.chain_id);
        assert_eq!(
            resolved.beacon_rpc.as_deref(),
            Some("https://override.example/beacon")
        );
    }

    #[test]
    fn l1_chain_spec_from_context_rejects_mismatched_preflight_override() {
        let mut ctx = sample_context(42, 11, 9);
        let mut l1_spec = SupportedChainSpecs::default()
            .get_chain_spec_with_chain_id(ctx.request.l1_chain_id)
            .expect("known l1 chain");
        l1_spec.chain_id += 1;
        ctx.preflight.resolved_l1_chain_spec = Some(l1_spec);

        let err = super::l1_chain_spec_from_context(&ctx).expect_err("chain id mismatch");

        assert!(matches!(err, RaikoError::InvalidRequestConfig(_)));
    }

    fn sample_provider() -> TestProvider {
        let origin_header = sample_l1_header(10, B256::from([0x66; 32]));
        let block = sample_block(42, 10, origin_header.hash_slow(), origin_header.state_root);
        let mut parent_block = reth_ethereum_primitives::Block::default();
        parent_block.header.number = block.header.number.saturating_sub(1);
        parent_block.header.timestamp = block.header.timestamp.saturating_sub(1);
        parent_block.header.gas_limit = block.header.gas_limit;
        let mut proposal_event = ShastaEventData::default();
        proposal_event.proposal.id = 42u64.try_into().expect("fits in uint48");
        proposal_event.proposal.proposer = Address::from([0x11; 20]);
        proposal_event.proposal.parentProposalHash = B256::from([0x22; 32]);
        proposal_event.proposal.originBlockNumber = 10u64.try_into().expect("fits in uint48");
        proposal_event.proposal.originBlockHash = origin_header.hash_slow();
        proposal_event.proposal.timestamp = 1_800_000_000u64.try_into().expect("fits in uint48");

        TestProvider {
            block,
            blocks: Vec::new(),
            parent_block,
            proposal_event,
            l1_headers: vec![origin_header],
            data_sources: Vec::new(),
            witnesses: Arc::new(Mutex::new(Vec::new())),
            witness_failures: Arc::new(AtomicUsize::new(0)),
            witness_calls: Arc::new(AtomicUsize::new(0)),
            tx_list_witness_supported: true,
            tx_list_witness_rejects_size: false,
            tx_list_witness_calls: Arc::new(AtomicUsize::new(0)),
            tx_list_witness_inputs: Arc::new(Mutex::new(Vec::new())),
            account_inputs: Arc::new(Mutex::new(Vec::new())),
            storage_proof_inputs: Arc::new(Mutex::new(Vec::new())),
            storage_witness_nodes: Arc::new(Mutex::new(vec![vec![WitnessStateNode::from_bytes(
                Bytes::from_static(&[0xc1, 0x80]),
            )]])),
        }
    }

    fn empty_replay_tx_lists(provider: &TestProvider) -> Vec<Bytes> {
        vec![
            super::encode_replay_tx_list(
                &provider.block,
                &BlockManifest {
                    timestamp: provider.block.header.timestamp,
                    coinbase: provider.block.header.beneficiary,
                    anchor_block_number: 10,
                    gas_limit: provider.block.header.gas_limit,
                    transactions: Vec::new(),
                },
            )
            .expect("encode tx list"),
        ]
    }

    fn unzen_active_chain_spec(name: &str, chain_id: u64) -> ChainSpec {
        ChainSpec {
            name: name.to_string(),
            chain_id,
            hard_forks: BTreeMap::from([(
                ForkId::Taiko(TaikoFork::Unzen),
                ForkCondition::Timestamp(0),
            )]),
            ..Default::default()
        }
    }

    /// Encode a payload into a single Kona-compatible blob, mirroring taiko-mono-rs
    /// `BlobCoder::code`. Test fixture only: raiko2 never encodes blobs in production and the
    /// vendored coder exposes decoding exclusively, so the helper round-trips its output through
    /// [`BlobCoder::decode_blob`] to stay faithful to the real codec.
    fn encode_kona_blob(payload: &[u8]) -> Vec<u8> {
        const ROUNDS: usize = 1024;
        const MAX_PAYLOAD: usize = (4 * 31 + 3) * ROUNDS - 4;

        fn read1(payload: &[u8], offset: &mut usize) -> u8 {
            let Some(&value) = payload.get(*offset) else {
                return 0;
            };
            *offset += 1;
            value
        }

        fn read31(buf: &mut [u8; 31], payload: &[u8], offset: &mut usize) {
            buf.fill(0);
            if *offset < payload.len() {
                let to_copy = (payload.len() - *offset).min(31);
                buf[..to_copy].copy_from_slice(&payload[*offset..*offset + to_copy]);
                *offset += to_copy;
            }
        }

        fn write_fe(blob: &mut [u8], fe_index: usize, header: u8, body: &[u8; 31]) {
            let start = fe_index * 32;
            blob[start] = header;
            blob[start + 1..start + 32].copy_from_slice(body);
        }

        assert!(
            !payload.is_empty() && payload.len() <= MAX_PAYLOAD,
            "test payload must be non-empty and fit into a single blob"
        );

        let mut blob = vec![0u8; BYTES_PER_BLOB];
        let mut offset = 0usize;
        let mut buf31 = [0u8; 31];

        for round in 0..ROUNDS {
            if offset >= payload.len() {
                break;
            }

            if round == 0 {
                // Round zero packs version 0 plus the 24-bit payload length before the first
                // 27 payload bytes.
                buf31.fill(0);
                let length = u32::try_from(payload.len()).expect("payload length fits in u32");
                buf31[1] = ((length >> 16) & 0xff) as u8;
                buf31[2] = ((length >> 8) & 0xff) as u8;
                buf31[3] = (length & 0xff) as u8;
                let to_copy = payload.len().min(27);
                buf31[4..4 + to_copy].copy_from_slice(&payload[..to_copy]);
                offset += to_copy;
            } else {
                read31(&mut buf31, payload, &mut offset);
            }
            let x = read1(payload, &mut offset);
            write_fe(&mut blob, 4 * round, x & 0b0011_1111, &buf31);

            read31(&mut buf31, payload, &mut offset);
            let y = read1(payload, &mut offset);
            write_fe(
                &mut blob,
                4 * round + 1,
                (y & 0b0000_1111) | ((x & 0b1100_0000) >> 2),
                &buf31,
            );

            read31(&mut buf31, payload, &mut offset);
            let z = read1(payload, &mut offset);
            write_fe(&mut blob, 4 * round + 2, z & 0b0011_1111, &buf31);

            read31(&mut buf31, payload, &mut offset);
            write_fe(
                &mut blob,
                4 * round + 3,
                ((z & 0b1100_0000) >> 2) | ((y & 0b1111_0000) >> 4),
                &buf31,
            );
        }

        let decoded =
            BlobCoder::decode_blob(&Blob::try_from(blob.as_slice()).expect("blob length"))
                .expect("test blob encoding must decode");
        assert_eq!(decoded, payload, "test blob encoding must round-trip");

        blob
    }

    fn blob_backed_shasta_slice() -> BlobSlice {
        BlobSlice {
            blobHashes: vec![B256::from([0x44; 32])],
            offset: 0usize.try_into().expect("fits in uint24"),
            timestamp: 0u64.try_into().expect("fits in uint48"),
        }
    }

    fn add_blob_backed_shasta_source(provider: &mut TestProvider) {
        provider.proposal_event.proposal.sources = vec![DerivationSource {
            isForcedInclusion: false,
            blobSlice: blob_backed_shasta_slice(),
        }];
        let manifest = DerivationSourceManifest {
            blocks: vec![BlockManifest {
                timestamp: provider.block.header.timestamp,
                coinbase: provider.block.header.beneficiary,
                anchor_block_number: 10,
                gas_limit: provider.block.header.gas_limit,
                transactions: Vec::new(),
            }],
        };
        provider.data_sources = vec![InputDataSource {
            tx_data_from_blob: vec![encode_kona_blob(
                &manifest.encode_and_compress().expect("encode manifest"),
            )],
            is_forced_inclusion: false,
            ..Default::default()
        }];
    }

    fn add_invalid_blob_backed_shasta_source_with_transaction(provider: &mut TestProvider) {
        let tx = sample_derived_tx();
        add_blob_backed_shasta_source_with_transactions(provider, vec![tx]);
    }

    fn add_blob_backed_shasta_source_with_transactions(
        provider: &mut TestProvider,
        transactions: Vec<reth_ethereum_primitives::TransactionSigned>,
    ) {
        provider.proposal_event.proposal.sources = vec![DerivationSource {
            isForcedInclusion: false,
            blobSlice: blob_backed_shasta_slice(),
        }];
        let manifest = DerivationSourceManifest {
            blocks: vec![BlockManifest {
                timestamp: 0,
                coinbase: Address::ZERO,
                anchor_block_number: 0,
                gas_limit: 0,
                transactions: transactions
                    .into_iter()
                    .map(|tx| {
                        alloy_rlp::decode_exact(alloy_rlp::encode(tx))
                            .expect("transaction decodes manifest transaction")
                    })
                    .collect(),
            }],
        };
        provider.data_sources = vec![InputDataSource {
            tx_data_from_blob: vec![encode_kona_blob(
                &manifest.encode_and_compress().expect("encode manifest"),
            )],
            is_forced_inclusion: false,
            ..Default::default()
        }];
    }

    #[tokio::test]
    async fn preflight_fetches_canonical_shasta_proposal_event() {
        let provider = sample_provider();
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let input = spec.preflight(&ctx, &provider).await.expect("preflight");

        assert_eq!(input.taiko.proposal_event.proposal.id.to::<u64>(), 42);
        assert_eq!(input.taiko.l1_header.number, 10);
        assert_eq!(
            input.taiko.proposal_event.proposal.originBlockHash,
            input.taiko.l1_header.hash_slow()
        );
        assert_eq!(input.taiko.l1_ancestor_headers.len(), 1);
        assert_eq!(input.taiko.prover_data.last_anchor_block_number, Some(9));
        assert_eq!(
            input.taiko.blob_proof_type,
            BlobProofType::ProofOfEquivalence
        );
        assert_eq!(
            input.witnesses[0].chain_spec,
            SupportedChainSpecs::default()
                .get_chain_spec_with_chain_id(167_013)
                .expect("supported chain")
        );
    }

    #[tokio::test]
    async fn canonical_core_rematerializes_the_existing_guest_input() {
        let provider = sample_provider();
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );
        let input = spec.preflight(&ctx, &provider).await.expect("preflight");
        let chain_spec = super::chain_spec_from_context(&ctx).expect("chain spec");

        let core = canonicalize_guest_input(&input);
        let materialized = materialize_guest_input(&core, &ctx, &chain_spec, ProofType::Native)
            .expect("materialize");

        assert_eq!(
            bincode::serialize(&input).expect("encode original"),
            bincode::serialize(&materialized).expect("encode materialized")
        );
    }

    #[test]
    fn canonical_carry_does_not_require_a_verifier_mapping() {
        let mut chain_spec = SupportedChainSpecs::default()
            .get_chain_spec_with_chain_id(167_013)
            .expect("supported Hoodi chain spec");
        chain_spec.verifier_address_forks.clear();
        let input = guest_input_for_proof_carry(chain_spec.clone());

        let carry = super::build_verifier_neutral_canonical_carry(&input, &chain_spec)
            .expect("canonical carry must be verifier-neutral");

        assert_eq!(carry.chain_id, chain_spec.chain_id);
        assert_eq!(carry.verifier, Address::ZERO);
        assert_eq!(carry.transition_input.proposal_id, input.taiko.proposal_id);
    }

    #[test]
    fn canonical_carry_matches_trusted_builder_except_for_verifier() {
        let chain_spec = SupportedChainSpecs::default()
            .get_chain_spec_with_chain_id(167_013)
            .expect("supported Hoodi chain spec");
        let input = guest_input_for_proof_carry(chain_spec.clone());
        let mut expected = raiko2_primitives_shasta::build_proof_carry_data_with_chain_spec(
            &input,
            ProofType::Native,
            &chain_spec,
        )
        .expect("build trusted carry");
        expected.verifier = Address::ZERO;

        let actual = super::build_verifier_neutral_canonical_carry(&input, &chain_spec)
            .expect("build canonical carry");

        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn materialization_injects_request_fields_without_changing_the_core() {
        let provider = sample_provider();
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );
        let input = spec.preflight(&ctx, &provider).await.expect("preflight");
        let core = canonicalize_guest_input(&input);
        let core_bytes = bincode::serialize(&core).expect("encode core");
        let chain_spec = super::chain_spec_from_context(&ctx).expect("chain spec");

        let mut changed_ctx = ctx;
        changed_ctx.request.prover = Some(Address::repeat_byte(0x71).to_string());
        changed_ctx.request.graffiti = Some(B256::repeat_byte(0x72).to_string());
        let materialized =
            materialize_guest_input(&core, &changed_ctx, &chain_spec, ProofType::Native)
                .expect("materialize");

        assert_eq!(
            materialized.taiko.prover_data.actual_prover,
            Address::repeat_byte(0x71)
        );
        assert_eq!(
            materialized.taiko.prover_data.graffiti,
            B256::repeat_byte(0x72)
        );
        assert_eq!(
            materialized.proof_carry_data.transition_input.actual_prover,
            Address::repeat_byte(0x71)
        );
        assert_eq!(
            core_bytes,
            bincode::serialize(&core).expect("re-encode core")
        );
    }

    #[tokio::test]
    async fn materialization_resolves_verifier_from_the_current_host_spec() {
        let provider = sample_provider();
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );
        let input = spec.preflight(&ctx, &provider).await.expect("preflight");
        let core = canonicalize_guest_input(&input);
        let original_spec = super::chain_spec_from_context(&ctx).expect("chain spec");
        let original = materialize_guest_input(&core, &ctx, &original_spec, ProofType::Native)
            .expect("materialize original");

        let mut changed_spec = original_spec;
        for verifier_map in changed_spec.verifier_address_forks.values_mut() {
            verifier_map.insert(ProofType::Sgx, Some(Address::repeat_byte(0x73)));
        }
        let changed = materialize_guest_input(&core, &ctx, &changed_spec, ProofType::Native)
            .expect("materialize changed");

        assert_ne!(
            original.proof_carry_data.verifier,
            changed.proof_carry_data.verifier
        );
        assert_eq!(
            changed.proof_carry_data.verifier,
            Address::repeat_byte(0x73)
        );
    }

    #[test]
    fn host_carry_validation_rejects_witness_chain_spec_verifier_tampering() {
        let trusted_spec = SupportedChainSpecs::default()
            .get_chain_spec_with_chain_id(167_013)
            .expect("supported Hoodi chain spec");
        let mut input = guest_input_for_proof_carry(trusted_spec.clone());

        let mut tampered_spec = trusted_spec.clone();
        for verifier_map in tampered_spec.verifier_address_forks.values_mut() {
            verifier_map.insert(ProofType::Sgx, Some(Address::from([0x99; 20])));
        }
        input.witnesses[0].chain_spec = tampered_spec;
        input.proof_carry_data =
            raiko2_primitives_shasta::build_proof_carry_data_from_witness_spec(
                &input,
                ProofType::Native,
            )
            .expect("build tampered carry data");

        let err = validate_materialized_carry(&input, ProofType::Native, &trusted_spec)
            .expect_err("trusted host validation should reject tampered verifier");

        assert!(err.to_string().contains("proof_carry_data mismatch"));
    }

    #[test]
    fn canonical_validation_rejects_manifest_proposal_mismatch() {
        let trusted_spec = SupportedChainSpecs::default()
            .get_chain_spec_with_chain_id(167_013)
            .expect("supported Hoodi chain spec");
        let mut input = guest_input_for_proof_carry(trusted_spec.clone());
        input.witnesses[0].block.header.extra_data = shasta_extra_data(7);
        let mut core = canonicalize_guest_input(&input);
        core.manifest.proposal_id = 8;
        let key = canonical_key_for_core(&core, &trusted_spec);

        let err = validate_canonical_preflight(&core, &key, &trusted_spec)
            .expect_err("proposal mismatch must fail");
        assert!(err.to_string().contains("proposal_id mismatch"));
    }

    #[tokio::test]
    async fn preflight_uses_tx_list_witnesses_for_shasta_sources() {
        let mut provider = sample_provider();
        add_blob_backed_shasta_source(&mut provider);
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let _input = spec.preflight(&ctx, &provider).await.expect("preflight");

        assert_eq!(provider.witness_calls.load(Ordering::SeqCst), 0);
        assert_eq!(provider.tx_list_witness_calls.load(Ordering::SeqCst), 1);
        let tx_lists = provider
            .tx_list_witness_inputs
            .lock()
            .expect("tx list witness inputs lock");
        assert_eq!(tx_lists.len(), 1);
        assert!(!tx_lists[0].is_empty());
    }

    #[tokio::test]
    async fn preflight_defaults_invalid_manifest_before_tx_list_witness() {
        let mut provider = sample_provider();
        add_invalid_blob_backed_shasta_source_with_transaction(&mut provider);
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let _input = spec.preflight(&ctx, &provider).await.expect("preflight");

        let tx_lists = provider
            .tx_list_witness_inputs
            .lock()
            .expect("tx list witness inputs lock");
        assert_eq!(tx_lists.len(), 1);
        let expected_anchor_only = super::encode_replay_tx_list(
            &provider.block,
            &BlockManifest {
                timestamp: provider.block.header.timestamp,
                coinbase: provider.block.header.beneficiary,
                anchor_block_number: 10,
                gas_limit: provider.block.header.gas_limit,
                transactions: Vec::new(),
            },
        )
        .expect("encode anchor-only tx list");
        assert_eq!(tx_lists[0], expected_anchor_only);
    }

    #[tokio::test]
    async fn preflight_fetches_only_anchor_account_state() {
        let mut provider = sample_provider();
        add_blob_backed_shasta_source(&mut provider);
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let _input = spec.preflight(&ctx, &provider).await.expect("preflight");

        let account_inputs = provider.account_inputs.lock().expect("account inputs lock");
        assert_eq!(
            &*account_inputs,
            &[vec![Address::from(TAIKO_GOLDEN_TOUCH_ADDRESS)]]
        );
    }

    #[tokio::test]
    async fn preflight_fetches_derived_tx_signer_account_state() {
        let provider = sample_provider();
        let tx = sample_derived_tx();
        let manifest_tx = alloy_rlp::decode_exact(alloy_rlp::encode(tx))
            .expect("transaction decodes manifest transaction");
        let tx_lists = vec![
            super::encode_replay_tx_list(
                &provider.block,
                &BlockManifest {
                    timestamp: provider.block.header.timestamp,
                    coinbase: provider.block.header.beneficiary,
                    anchor_block_number: 10,
                    gas_limit: provider.block.header.gas_limit,
                    transactions: vec![manifest_tx],
                },
            )
            .expect("encode tx list"),
        ];
        let signers =
            super::derived_tx_list_signers(&tx_lists[0]).expect("recover derived tx list signers");
        assert!(!signers.is_empty());
        let chain_spec = unzen_active_chain_spec("taiko_hoodi", 167_013);

        let (_chunk_index, witnesses) = super::fetch_preflight_chunk(
            &provider,
            42,
            0,
            1,
            std::slice::from_ref(&provider.block),
            super::PreflightTxListWitness {
                tx_lists: Some(&tx_lists),
                canonical_block_matches_manifest: false,
            },
            chain_spec,
        )
        .await
        .expect("fetch preflight chunk");

        assert_eq!(witnesses.len(), 1);
        assert_eq!(provider.tx_list_witness_calls.load(Ordering::SeqCst), 1);
        let account_inputs = provider.account_inputs.lock().expect("account inputs lock");
        assert_eq!(account_inputs.len(), 1);
        assert!(account_inputs[0].contains(&Address::from(TAIKO_GOLDEN_TOUCH_ADDRESS)));
        for signer in signers {
            assert!(account_inputs[0].contains(&signer));
        }
    }

    #[test]
    fn derived_tx_list_signers_skip_unrecoverable_transactions() {
        let provider = sample_provider();
        let manifest_tx = alloy_rlp::decode_exact(alloy_rlp::encode(sample_unrecoverable_tx()))
            .expect("transaction decodes manifest transaction");
        let tx_list = super::encode_replay_tx_list(
            &provider.block,
            &BlockManifest {
                timestamp: provider.block.header.timestamp,
                coinbase: provider.block.header.beneficiary,
                anchor_block_number: 10,
                gas_limit: provider.block.header.gas_limit,
                transactions: vec![manifest_tx],
            },
        )
        .expect("encode tx list");

        let signers =
            super::derived_tx_list_signers(&tx_list).expect("decode derived tx list signers");

        assert!(signers.is_empty());
    }

    #[test]
    fn derived_tx_list_signers_skip_blob_candidates_and_preserve_allowed_order() {
        let provider = sample_provider();
        let first = sample_derived_tx();
        let blob: reth_ethereum_primitives::TransactionSigned = alloy_consensus::TxEip4844 {
            chain_id: 167_013,
            gas_limit: 21_000,
            max_fee_per_gas: 1,
            max_fee_per_blob_gas: 1,
            to: Address::from([0x55; 20]),
            blob_versioned_hashes: vec![B256::from([1; 32])],
            ..Default::default()
        }
        .into_signed(Signature::test_signature())
        .into();
        assert!(
            blob.recover_signer().is_ok(),
            "the blob candidate must be recoverable"
        );
        let last: reth_ethereum_primitives::TransactionSigned = TxEip1559 {
            chain_id: 167_013,
            nonce: 2,
            gas_limit: 21_000,
            max_fee_per_gas: 1,
            to: TxKind::Call(Address::from([0x66; 20])),
            ..Default::default()
        }
        .into_signed(Signature::test_signature())
        .into();
        let expected = vec![
            first.recover_signer().unwrap(),
            last.recover_signer().unwrap(),
        ];
        let transactions = [first, blob, last]
            .into_iter()
            .map(|tx| {
                alloy_rlp::decode_exact(alloy_rlp::encode(tx))
                    .expect("transaction decodes as manifest transaction")
            })
            .collect();
        let tx_list = super::encode_replay_tx_list(
            &provider.block,
            &BlockManifest {
                timestamp: provider.block.header.timestamp,
                coinbase: provider.block.header.beneficiary,
                anchor_block_number: 10,
                gas_limit: provider.block.header.gas_limit,
                transactions,
            },
        )
        .expect("encode tx list");

        assert_eq!(super::derived_tx_list_signers(&tx_list).unwrap(), expected);
    }

    #[tokio::test]
    async fn unzen_tx_list_preflight_uses_tx_list_witness_even_on_mainnet_chain_id() {
        let provider = sample_provider();
        let tx_lists = empty_replay_tx_lists(&provider);
        let chain_spec = unzen_active_chain_spec("taiko_mainnet", super::TAIKO_MAINNET_CHAIN_ID);

        let (_chunk_index, witnesses) = super::fetch_preflight_chunk(
            &provider,
            42,
            0,
            1,
            std::slice::from_ref(&provider.block),
            super::PreflightTxListWitness {
                tx_lists: Some(&tx_lists),
                canonical_block_matches_manifest: false,
            },
            chain_spec,
        )
        .await
        .expect("fetch preflight chunk");

        assert_eq!(witnesses.len(), 1);
        assert_eq!(provider.witness_calls.load(Ordering::SeqCst), 0);
        assert_eq!(provider.tx_list_witness_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unzen_tx_list_preflight_rejects_provider_without_tx_list_witness() {
        let mut provider = sample_provider();
        provider.tx_list_witness_supported = false;
        let tx_lists = empty_replay_tx_lists(&provider);
        let chain_spec = unzen_active_chain_spec("taiko_mainnet", super::TAIKO_MAINNET_CHAIN_ID);

        let err = super::fetch_preflight_chunk(
            &provider,
            42,
            0,
            1,
            std::slice::from_ref(&provider.block),
            super::PreflightTxListWitness {
                tx_lists: Some(&tx_lists),
                canonical_block_matches_manifest: false,
            },
            chain_spec,
        )
        .await
        .expect_err("preflight should require tx-list witness support after Unzen");

        assert!(err.to_string().contains("tx-list execution witnesses"));
        assert_eq!(provider.witness_calls.load(Ordering::SeqCst), 0);
        assert_eq!(provider.tx_list_witness_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn preflight_rejects_tx_list_count_mismatch() {
        let provider = sample_provider();
        let tx_lists = Vec::new();
        let chain_spec = ChainSpec {
            name: "taiko_hoodi".to_string(),
            chain_id: 167_013,
            ..Default::default()
        };

        let err = super::fetch_preflight_chunk(
            &provider,
            42,
            0,
            1,
            std::slice::from_ref(&provider.block),
            super::PreflightTxListWitness {
                tx_lists: Some(&tx_lists),
                canonical_block_matches_manifest: false,
            },
            chain_spec,
        )
        .await
        .expect_err("mismatched tx-list count should be rejected");

        assert!(
            err.to_string()
                .contains("tx-list witness count (0) does not match block count (1)")
        );
    }

    #[tokio::test]
    async fn preflight_rejects_block_number_mismatch_from_provider() {
        let provider = sample_provider();
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.l2_block_range = Some(L2BlockRange { start: 2, end: 2 });
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let err = spec
            .preflight(&ctx, &provider)
            .await
            .expect_err("provider block number mismatch should be rejected");

        assert!(err.to_string().contains("provider returned block 1"));
        assert!(err.to_string().contains("requested block 2"));
    }

    #[tokio::test]
    async fn preflight_retries_transient_witness_rpc_errors() {
        let provider = sample_provider();
        provider.witness_failures.store(1, Ordering::SeqCst);
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let input = spec.preflight(&ctx, &provider).await.expect("preflight");

        assert_eq!(input.witnesses.len(), 1);
        assert_eq!(provider.witness_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn preflight_chunk_operation_includes_proposal_and_block_range() {
        let operation =
            super::preflight_chunk_operation(2156, 19, 48, &[10_834_703, 10_834_704], true);

        assert_eq!(
            operation,
            "shasta preflight chunk 19 proposal_id=2156 chunk_count=48 blocks=10834703..10834704 block_count=2 tx_list_witness=true"
        );
    }

    #[test]
    fn extract_block_range_requires_explicit_l2_block_range() {
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.l2_block_range = None;

        let err = super::extract_block_range(&ctx).expect_err("missing range");

        assert!(
            err.to_string()
                .contains("request l2_block_range is required for Shasta preflight")
        );
    }

    #[test]
    fn extract_block_range_accepts_unzen_max_blocks() {
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.l2_chain_id = 167_001;
        ctx.request.l2_block_range = Some(L2BlockRange {
            start: 1,
            end: u64::try_from(super::UNZEN_DERIVATION_SOURCE_MAX_BLOCKS).expect("fits u64"),
        });

        let (blocks, proposal_id) = super::extract_block_range(&ctx).expect("valid range");

        assert_eq!(proposal_id, 42);
        assert_eq!(blocks.len(), super::UNZEN_DERIVATION_SOURCE_MAX_BLOCKS);
    }

    #[test]
    fn extract_block_range_accepts_forced_inclusion_prefix() {
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.l2_chain_id = 167_001;
        let max_blocks = u64::try_from(super::unzen_proposal_block_ceiling()).expect("fits u64");
        ctx.request.l2_block_range = Some(L2BlockRange {
            start: 1,
            end: max_blocks,
        });

        let (blocks, _) = super::extract_block_range(&ctx).expect("proposal ceiling");

        assert_eq!(blocks.len(), super::unzen_proposal_block_ceiling());
    }

    #[test]
    fn extract_block_range_rejects_more_than_proposal_ceiling() {
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.l2_chain_id = 167_001;
        let max_blocks = u64::try_from(super::unzen_proposal_block_ceiling()).expect("fits u64");
        ctx.request.l2_block_range = Some(L2BlockRange {
            start: 1,
            end: max_blocks + 1,
        });
        let err = super::extract_block_range(&ctx).expect_err("oversized range");

        assert!(err.to_string().contains("contains 779 blocks, max 778"));
    }

    #[test]
    fn derivation_source_limit_counts_each_forced_inclusion_as_one_block() {
        let chain_spec = unzen_active_chain_spec("taiko_devnet", 167_001);
        let mut sources = vec![DerivationSource {
            isForcedInclusion: false,
            ..Default::default()
        }];
        for _ in 0..super::MAX_FORCED_INCLUSIONS_PER_PROPOSAL {
            sources.insert(
                0,
                DerivationSource {
                    isForcedInclusion: true,
                    ..Default::default()
                },
            );
        }
        let accepted = usize::from(super::MAX_FORCED_INCLUSIONS_PER_PROPOSAL)
            + super::UNZEN_DERIVATION_SOURCE_MAX_BLOCKS;

        super::validate_derivation_source_block_limit(accepted, &sources, 1, 0, &chain_spec)
            .expect("ten forced inclusions plus one full normal source");

        let err = super::validate_derivation_source_block_limit(
            accepted + 1,
            &sources,
            1,
            0,
            &chain_spec,
        )
        .expect_err("one block past the source mix");
        assert!(err.to_string().contains("contains 779 blocks, max 778"));

        let normal_only = [DerivationSource {
            isForcedInclusion: false,
            ..Default::default()
        }];
        let err = super::validate_derivation_source_block_limit(
            super::UNZEN_DERIVATION_SOURCE_MAX_BLOCKS + 1,
            &normal_only,
            1,
            0,
            &chain_spec,
        )
        .expect_err("a single normal source stays at the per-source cap");
        assert!(err.to_string().contains("contains 769 blocks, max 768"));
    }

    #[tokio::test]
    async fn tx_list_size_limit_falls_back_when_manifest_matches_the_block() {
        let mut provider = sample_provider();
        provider.tx_list_witness_rejects_size = true;
        let tx_lists = empty_replay_tx_lists(&provider);
        let chain_spec = unzen_active_chain_spec("taiko_mainnet", super::TAIKO_MAINNET_CHAIN_ID);

        let (_chunk_index, witnesses) = super::fetch_preflight_chunk(
            &provider,
            42,
            0,
            1,
            std::slice::from_ref(&provider.block),
            super::PreflightTxListWitness {
                tx_lists: Some(&tx_lists),
                canonical_block_matches_manifest: true,
            },
            chain_spec,
        )
        .await
        .expect("matching manifest can use the canonical witness");

        assert_eq!(witnesses.len(), 1);
        assert_eq!(provider.tx_list_witness_calls.load(Ordering::SeqCst), 1);
        assert_eq!(provider.witness_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn tx_list_size_limit_does_not_fall_back_when_manifest_has_skipped_transactions() {
        let mut provider = sample_provider();
        provider.tx_list_witness_rejects_size = true;
        let tx_lists = empty_replay_tx_lists(&provider);
        let chain_spec = unzen_active_chain_spec("taiko_mainnet", super::TAIKO_MAINNET_CHAIN_ID);

        let err = super::fetch_preflight_chunk(
            &provider,
            42,
            0,
            1,
            std::slice::from_ref(&provider.block),
            super::PreflightTxListWitness {
                tx_lists: Some(&tx_lists),
                canonical_block_matches_manifest: false,
            },
            chain_spec,
        )
        .await
        .expect_err("skipped manifest transactions must not reuse the canonical witness");

        assert!(err.to_string().contains("exceeds raw limit"));
        assert_eq!(provider.witness_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn executed_transactions_match_manifest_detects_skipped_transactions() {
        let provider = sample_provider();
        let empty = BlockManifest {
            timestamp: provider.block.header.timestamp,
            coinbase: provider.block.header.beneficiary,
            anchor_block_number: 10,
            gas_limit: provider.block.header.gas_limit,
            transactions: vec![],
        };
        assert!(super::executed_transactions_match_manifest(
            std::slice::from_ref(&provider.block),
            std::slice::from_ref(&empty),
        ));

        let manifest_tx = alloy_rlp::decode_exact(alloy_rlp::encode(sample_derived_tx()))
            .expect("transaction decodes manifest transaction");
        let skipped = BlockManifest {
            transactions: vec![manifest_tx],
            ..empty
        };
        assert!(!super::executed_transactions_match_manifest(
            std::slice::from_ref(&provider.block),
            std::slice::from_ref(&skipped),
        ));

        let tx = sample_derived_tx();
        let mut block = provider.block.clone();
        block.body.transactions.push(tx.clone());
        let manifest_tx = alloy_rlp::decode_exact(alloy_rlp::encode(&tx))
            .expect("transaction decodes manifest transaction");
        let matching = BlockManifest {
            timestamp: provider.block.header.timestamp,
            coinbase: provider.block.header.beneficiary,
            anchor_block_number: 10,
            gas_limit: provider.block.header.gas_limit,
            transactions: vec![manifest_tx],
        };
        assert!(super::executed_transactions_match_manifest(
            std::slice::from_ref(&block),
            std::slice::from_ref(&matching),
        ));
    }

    #[test]
    fn tx_list_debug_size_limited_matches_reth_and_geth_messages() {
        for message in [
            "tx list size 16777217 exceeds raw limit 16777216",
            "tx list compressed size 135773 exceeds block DA limit 131072",
            "tx list compressed size 135773 exceeds block data limit 131072",
        ] {
            assert!(
                super::tx_list_debug_size_limited(&RaikoError::RPC(message.to_string())),
                "{message}"
            );
        }
        assert!(!super::tx_list_debug_size_limited(&RaikoError::RPC(
            "connection reset".to_string()
        )));
        assert!(!super::tx_list_debug_size_limited(
            &RaikoError::FeatureNotSupportedError(
                "provider does not support tx-list execution witnesses".to_string(),
            )
        ));
    }

    #[tokio::test]
    async fn unzen_boundary_rejects_before_witness_fetch() {
        let activation = alethia_mainnet_unzen_timestamp();
        for rejected_timestamp in 0..3 {
            let mut provider = sample_provider();
            provider.proposal_event.proposal.timestamp = activation.try_into().unwrap();
            provider.block.header.timestamp = activation;
            let mut second = provider.block.clone();
            second.header.number += 1;
            second.header.timestamp += 1;
            provider.blocks = vec![provider.block.clone(), second];
            match rejected_timestamp {
                0 => {
                    provider.proposal_event.proposal.timestamp =
                        (activation - 1).try_into().unwrap()
                }
                1 => {
                    provider.block.header.timestamp = activation - 1;
                    provider.blocks[0] = provider.block.clone();
                }
                _ => provider.blocks[1].header.timestamp = activation - 1,
            }
            let mut ctx = sample_context(42, 11, 9);
            ctx.request.l2_chain_id = super::TAIKO_MAINNET_CHAIN_ID;
            ctx.request.l2_block_range = Some(L2BlockRange { start: 1, end: 2 });
            let spec = ShastaSpec::new(
                PipelineKey::ShastaNative,
                (),
                NativeBackend,
                provider.clone(),
            );
            let error = spec
                .preflight(&ctx, &provider)
                .await
                .expect_err("unsupported timestamp");
            assert!(
                error.to_string().contains("Unzen"),
                "case {rejected_timestamp}: {error}"
            );
            assert_eq!(provider.witness_calls.load(Ordering::SeqCst), 0);
            assert_eq!(provider.tx_list_witness_calls.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn unzen_boundary_accepts_activation() {
        let activation = alethia_mainnet_unzen_timestamp();
        let mut provider = sample_provider();
        provider.proposal_event.proposal.timestamp = activation.try_into().unwrap();
        provider.block.header.timestamp = activation;
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.l2_chain_id = super::TAIKO_MAINNET_CHAIN_ID;
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );
        let input = spec
            .preflight(&ctx, &provider)
            .await
            .expect("activation is supported");
        assert_eq!(input.witnesses.len(), 1);
    }

    #[tokio::test]
    async fn preflight_rejects_kzg_versioned_hash_hint_for_sp1() {
        let provider = sample_provider();
        let mut ctx = sample_context(42, 11, 9);
        ctx.request.proof_type = ProofType::Sp1;
        ctx.request.blob_proof_type = Some("kzg_versioned_hash".to_string());
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let err = spec
            .preflight(&ctx, &provider)
            .await
            .expect_err("kzg_versioned_hash should be rejected");
        assert!(err.to_string().contains("invalid blob_proof_type"));
    }

    #[tokio::test]
    async fn preflight_accepts_repeated_last_anchor_with_l1_headers() {
        let provider = sample_provider();
        let ctx = sample_context(42, 11, 10);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let input = spec.preflight(&ctx, &provider).await.expect("preflight");

        assert_eq!(input.taiko.l1_ancestor_headers.len(), 1);
        assert_eq!(input.taiko.l1_header.number, 10);
    }

    #[tokio::test]
    async fn preflight_bypasses_stalled_anchor_linkage() {
        let mut provider = sample_provider();
        let l1_headers = sample_l1_header_chain(10, 200);
        let anchor_header = l1_headers.first().expect("anchor header").clone();
        let origin_header = l1_headers.last().expect("origin header").clone();
        provider.block = sample_block(
            42,
            anchor_header.number,
            anchor_header.hash_slow(),
            anchor_header.state_root,
        );
        provider.proposal_event.proposal.originBlockNumber =
            origin_header.number.try_into().expect("fits in uint48");
        provider.proposal_event.proposal.originBlockHash = origin_header.hash_slow();
        provider.l1_headers = l1_headers;
        let ctx = sample_context(42, 201, 10);
        let chain_spec = super::chain_spec_from_context(&ctx).expect("chain spec");
        let parent_checkpoint = AnchorCheckpoint {
            block_number: anchor_header.number,
            block_hash: anchor_header.hash_slow(),
            state_root: anchor_header.state_root,
        };
        let checkpoint_store = chain_spec
            .checkpoint_store_contract
            .expect("checkpoint store");
        let (_, parent_checkpoint_nodes) =
            parent_checkpoint_state_witness(checkpoint_store, parent_checkpoint);
        *provider
            .storage_witness_nodes
            .lock()
            .expect("storage witness nodes lock") = vec![parent_checkpoint_nodes];
        *provider.witnesses.lock().expect("witnesses lock") =
            vec![stateless_input_with_parent_checkpoint(&chain_spec, parent_checkpoint).witness];
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let input = spec.preflight(&ctx, &provider).await.expect("preflight");

        assert!(input.taiko.l1_ancestor_headers.is_empty());
        assert_eq!(input.taiko.l1_header.number, origin_header.number);
        let (block_hash_slot, state_root_slot) =
            shasta_checkpoint_storage_slots(anchor_header.number);
        assert_eq!(
            *provider
                .storage_proof_inputs
                .lock()
                .expect("storage proof inputs lock"),
            vec![vec![(
                checkpoint_store,
                vec![
                    storage_slot_key(block_hash_slot),
                    storage_slot_key(state_root_slot)
                ]
            )]]
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn preflight_derives_forced_prefix_from_sources_then_normal_anchor_catchup() {
        let mut provider = sample_provider();
        let parent_anchor_block_number = 7;
        let parent_checkpoint = AnchorCheckpoint {
            block_number: parent_anchor_block_number,
            block_hash: B256::from([0x07; 32]),
            state_root: B256::from([0x17; 32]),
        };
        let l1_headers = sample_l1_header_chain(200, 205);
        let normal_anchor_header = l1_headers.first().expect("normal anchor header").clone();
        let origin_header = l1_headers.last().expect("origin header").clone();
        let mut forced_block = sample_block(
            42,
            parent_checkpoint.block_number,
            parent_checkpoint.block_hash,
            parent_checkpoint.state_root,
        );
        let unzen_timestamp = alethia_hoodi_unzen_timestamp();
        forced_block.header.number = 1;
        forced_block.header.timestamp = unzen_timestamp;
        forced_block.header.gas_limit = 30_000_000;
        let mut normal_block = sample_block(
            42,
            normal_anchor_header.number,
            normal_anchor_header.hash_slow(),
            normal_anchor_header.state_root,
        );
        normal_block.header.number = 2;
        normal_block.header.timestamp = unzen_timestamp + 1;
        normal_block.header.gas_limit = 30_000_000;
        provider.block = forced_block.clone();
        provider.blocks = vec![forced_block, normal_block.clone()];
        provider.parent_block.header.number = 0;
        provider.parent_block.header.timestamp = unzen_timestamp.saturating_sub(1);
        provider.parent_block.header.gas_limit = 30_000_000;
        provider.proposal_event.proposal.originBlockNumber =
            origin_header.number.try_into().expect("fits in uint48");
        provider.proposal_event.proposal.originBlockHash = origin_header.hash_slow();
        provider.proposal_event.proposal.timestamp = normal_block
            .header
            .timestamp
            .try_into()
            .expect("fits in uint48");
        provider.proposal_event.proposal.sources = vec![
            DerivationSource {
                isForcedInclusion: true,
                blobSlice: BlobSlice {
                    blobHashes: Vec::new(),
                    offset: 0usize.try_into().expect("fits in uint24"),
                    timestamp: 0u64.try_into().expect("fits in uint48"),
                },
            },
            DerivationSource {
                isForcedInclusion: false,
                blobSlice: blob_backed_shasta_slice(),
            },
        ];
        let normal_manifest = DerivationSourceManifest {
            blocks: vec![BlockManifest {
                timestamp: normal_block.header.timestamp,
                coinbase: normal_block.header.beneficiary,
                anchor_block_number: normal_anchor_header.number,
                gas_limit: normal_block.header.gas_limit,
                transactions: Vec::new(),
            }],
        };
        provider.data_sources = vec![
            // The forced source stays the legitimate empty shape (no blob hashes, no payload):
            // it derives the default manifest instead of decoding host-supplied bytes.
            InputDataSource {
                is_forced_inclusion: true,
                ..Default::default()
            },
            InputDataSource {
                tx_data_from_blob: vec![encode_kona_blob(
                    &normal_manifest
                        .encode_and_compress()
                        .expect("encode normal manifest"),
                )],
                is_forced_inclusion: false,
                ..Default::default()
            },
        ];
        provider.l1_headers = l1_headers;
        let ctx = {
            let mut ctx = sample_context(42, 205, parent_anchor_block_number);
            ctx.request.l2_block_range = Some(L2BlockRange { start: 1, end: 2 });
            ctx
        };
        let chain_spec = super::chain_spec_from_context(&ctx).expect("chain spec");
        let checkpoint_store = chain_spec
            .checkpoint_store_contract
            .expect("checkpoint store");
        let (_, parent_checkpoint_nodes) =
            parent_checkpoint_state_witness(checkpoint_store, parent_checkpoint);
        *provider
            .storage_witness_nodes
            .lock()
            .expect("storage witness nodes lock") = vec![parent_checkpoint_nodes];
        *provider.witnesses.lock().expect("witnesses lock") = vec![
            stateless_input_with_parent_checkpoint(&chain_spec, parent_checkpoint).witness,
            ExecutionWitness::default(),
        ];
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let input = spec.preflight(&ctx, &provider).await.expect("preflight");

        assert_eq!(input.witnesses.len(), 2);
        assert_eq!(input.taiko.l1_ancestor_headers.len(), 6);
        assert_eq!(input.taiko.l1_ancestor_headers[0].number, 200);
        assert_eq!(input.taiko.l1_header.number, origin_header.number);
        assert_eq!(input.taiko.data_sources.len(), 2);
        let tx_lists = provider
            .tx_list_witness_inputs
            .lock()
            .expect("tx list witness inputs lock");
        assert_eq!(tx_lists.len(), 2);
        let (block_hash_slot, state_root_slot) =
            shasta_checkpoint_storage_slots(parent_anchor_block_number);
        assert_eq!(
            *provider
                .storage_proof_inputs
                .lock()
                .expect("storage proof inputs lock"),
            vec![vec![(
                checkpoint_store,
                vec![
                    storage_slot_key(block_hash_slot),
                    storage_slot_key(state_root_slot)
                ]
            )]]
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn preflight_accepts_forced_prefix_then_normal_anchor_catchup() {
        let mut provider = sample_provider();
        let parent_anchor_block_number = 7;
        let parent_checkpoint = AnchorCheckpoint {
            block_number: parent_anchor_block_number,
            block_hash: B256::from([0x07; 32]),
            state_root: B256::from([0x17; 32]),
        };
        let l1_headers = sample_l1_header_chain(200, 205);
        let normal_anchor_header = l1_headers.first().expect("normal anchor header").clone();
        let origin_header = l1_headers.last().expect("origin header").clone();
        let mut blocks = Vec::new();
        for index in 0_u64..5 {
            let (anchor_number, anchor_hash, anchor_state_root) = if index < 4 {
                (
                    parent_anchor_block_number,
                    B256::from([0x07; 32]),
                    B256::from([0x17; 32]),
                )
            } else {
                (
                    normal_anchor_header.number,
                    normal_anchor_header.hash_slow(),
                    normal_anchor_header.state_root,
                )
            };
            let mut block = sample_block(42, anchor_number, anchor_hash, anchor_state_root);
            block.header.number = 1 + index;
            blocks.push(block);
        }
        let source_spans = [
            AnchorSourceSpan {
                is_forced_inclusion: true,
                block_count: 1,
            },
            AnchorSourceSpan {
                is_forced_inclusion: true,
                block_count: 1,
            },
            AnchorSourceSpan {
                is_forced_inclusion: true,
                block_count: 1,
            },
            AnchorSourceSpan {
                is_forced_inclusion: true,
                block_count: 1,
            },
            AnchorSourceSpan {
                is_forced_inclusion: false,
                block_count: 1,
            },
        ];
        provider.l1_headers = l1_headers;
        provider.proposal_event.proposal.originBlockNumber =
            origin_header.number.try_into().expect("fits in uint48");
        provider.proposal_event.proposal.originBlockHash = origin_header.hash_slow();
        let mut manifest = raiko2_protocol_shasta::TaikoManifest {
            proposal_event: provider.proposal_event.clone(),
            prover_data: raiko2_protocol::TaikoProverData {
                last_anchor_block_number: Some(parent_anchor_block_number),
                ..Default::default()
            },
            ..Default::default()
        };

        super::hydrate_shasta_l1_headers(
            &provider,
            167_013,
            &blocks,
            &mut manifest,
            Some(&source_spans),
        )
        .await
        .expect("mixed forced/normal anchors should hydrate L1 headers");

        assert_eq!(
            manifest
                .l1_ancestor_headers
                .iter()
                .map(|header| header.number)
                .collect::<Vec<_>>(),
            vec![200, 201, 202, 203, 204, 205]
        );
        assert_eq!(manifest.l1_header.number, origin_header.number);

        let ctx = sample_context(42, 205, parent_anchor_block_number);
        let chain_spec = super::chain_spec_from_context(&ctx).expect("chain spec");
        let checkpoint_store = chain_spec
            .checkpoint_store_contract
            .expect("checkpoint store");
        let (_, parent_checkpoint_nodes) =
            parent_checkpoint_state_witness(checkpoint_store, parent_checkpoint);
        *provider
            .storage_witness_nodes
            .lock()
            .expect("storage witness nodes lock") = vec![parent_checkpoint_nodes];
        let mut witnesses = vec![stateless_input_with_parent_checkpoint(
            &chain_spec,
            parent_checkpoint,
        )];
        super::hydrate_shasta_parent_checkpoint_witness(
            &provider,
            &chain_spec,
            &blocks,
            &manifest,
            Some(&source_spans),
            &mut witnesses,
        )
        .await
        .expect("forced prefix should request parent checkpoint proof");

        let (block_hash_slot, state_root_slot) =
            shasta_checkpoint_storage_slots(parent_anchor_block_number);
        assert_eq!(
            *provider
                .storage_proof_inputs
                .lock()
                .expect("storage proof inputs lock"),
            vec![vec![(
                checkpoint_store,
                vec![
                    storage_slot_key(block_hash_slot),
                    storage_slot_key(state_root_slot)
                ]
            )]]
        );
    }

    #[tokio::test]
    async fn preflight_rejects_forced_prefix_parent_checkpoint_mismatch() {
        let mut provider = sample_provider();
        let parent_anchor_block_number = 7;
        let parent_checkpoint = AnchorCheckpoint {
            block_number: parent_anchor_block_number,
            block_hash: B256::from([0x07; 32]),
            state_root: B256::from([0x17; 32]),
        };
        let wrong_forced_checkpoint = AnchorCheckpoint {
            block_number: parent_anchor_block_number,
            block_hash: B256::from([0x99; 32]),
            state_root: parent_checkpoint.state_root,
        };
        let l1_headers = sample_l1_header_chain(200, 205);
        let normal_anchor_header = l1_headers.first().expect("normal anchor header").clone();
        let origin_header = l1_headers.last().expect("origin header").clone();
        let mut blocks = vec![sample_block(
            42,
            wrong_forced_checkpoint.block_number,
            wrong_forced_checkpoint.block_hash,
            wrong_forced_checkpoint.state_root,
        )];
        blocks[0].header.number = 1;
        let mut normal_block = sample_block(
            42,
            normal_anchor_header.number,
            normal_anchor_header.hash_slow(),
            normal_anchor_header.state_root,
        );
        normal_block.header.number = 2;
        blocks.push(normal_block);
        let source_spans = [
            AnchorSourceSpan {
                is_forced_inclusion: true,
                block_count: 1,
            },
            AnchorSourceSpan {
                is_forced_inclusion: false,
                block_count: 1,
            },
        ];
        provider.l1_headers = l1_headers;
        provider.proposal_event.proposal.originBlockNumber =
            origin_header.number.try_into().expect("fits in uint48");
        provider.proposal_event.proposal.originBlockHash = origin_header.hash_slow();
        let manifest = raiko2_protocol_shasta::TaikoManifest {
            proposal_event: provider.proposal_event.clone(),
            prover_data: raiko2_protocol::TaikoProverData {
                last_anchor_block_number: Some(parent_anchor_block_number),
                ..Default::default()
            },
            ..Default::default()
        };
        let ctx = sample_context(42, 205, parent_anchor_block_number);
        let chain_spec = super::chain_spec_from_context(&ctx).expect("chain spec");
        let checkpoint_store = chain_spec
            .checkpoint_store_contract
            .expect("checkpoint store");
        let (_, parent_checkpoint_nodes) =
            parent_checkpoint_state_witness(checkpoint_store, parent_checkpoint);
        *provider
            .storage_witness_nodes
            .lock()
            .expect("storage witness nodes lock") = vec![parent_checkpoint_nodes];
        let mut witnesses = vec![stateless_input_with_parent_checkpoint(
            &chain_spec,
            parent_checkpoint,
        )];

        let err = super::hydrate_shasta_parent_checkpoint_witness(
            &provider,
            &chain_spec,
            &blocks,
            &manifest,
            Some(&source_spans),
            &mut witnesses,
        )
        .await
        .expect_err("forced prefix checkpoint mismatch should fail in preflight");

        assert!(
            err.to_string()
                .contains("forced inclusion anchor checkpoint")
        );
    }

    #[test]
    fn derive_preflight_tx_lists_rejects_manifest_block_count_mismatch() {
        let provider = sample_provider();
        let source_data = super::PreflightSourceData {
            manifest_blocks: Vec::new(),
            source_spans: Vec::new(),
        };

        let err = super::derive_preflight_tx_lists(Some(&source_data), &[provider.block])
            .expect_err("manifest/block count mismatch should fail");

        assert!(err.to_string().contains("manifest block count"));
    }

    #[tokio::test]
    async fn preflight_hydrates_canonical_shasta_data_sources() {
        let mut provider = sample_provider();
        let blob_bytes = vec![0; BYTES_PER_BLOB];
        provider.proposal_event.proposal.sources = vec![DerivationSource {
            isForcedInclusion: false,
            blobSlice: BlobSlice {
                blobHashes: vec![B256::from([0x44; 32])],
                offset: 0u32.try_into().expect("fits in uint24"),
                timestamp: 777u64.try_into().expect("fits in uint48"),
            },
        }];
        provider.data_sources = vec![InputDataSource {
            tx_data_from_calldata: Vec::new(),
            tx_data_from_blob: vec![blob_bytes.clone()],
            blob_commitments: vec![vec![4; 48]],
            blob_proofs: vec![vec![5; 48]],
            is_forced_inclusion: false,
        }];
        let ctx = sample_context(42, 11, 9);
        let spec = ShastaSpec::new(
            PipelineKey::ShastaNative,
            (),
            NativeBackend,
            provider.clone(),
        );

        let input = spec.preflight(&ctx, &provider).await.expect("preflight");

        assert_eq!(input.taiko.data_sources.len(), 1);
        assert_eq!(
            input.taiko.data_sources[0].tx_data_from_blob,
            vec![blob_bytes]
        );
        assert_eq!(
            input.taiko.data_sources[0].blob_commitments,
            vec![vec![4; 48]]
        );
        assert_eq!(input.taiko.data_sources[0].blob_proofs, vec![vec![5; 48]]);
    }

    fn chain_numbers(headers: &[Header]) -> Vec<u64> {
        headers.iter().map(|h| h.number).collect()
    }

    fn checkpoint_for(header: &Header) -> AnchorCheckpoint {
        AnchorCheckpoint {
            block_number: header.number,
            block_hash: header.hash_slow(),
            state_root: header.state_root,
        }
    }

    #[test]
    fn linkage_host_accepts_contiguous_chain_with_matching_checkpoint() {
        let headers = sample_l1_header_chain(10, 12);
        let numbers = chain_numbers(&headers);
        let checkpoints = vec![checkpoint_for(&headers[0])];
        let origin_hash = headers.last().unwrap().hash_slow();
        validate_l1_headers(&headers, &numbers, &checkpoints, origin_hash).expect("valid chain");
    }

    #[test]
    fn linkage_host_rejects_empty_headers() {
        let err = validate_l1_headers(&[], &[], &[], B256::ZERO).expect_err("empty");
        assert!(
            matches!(err, RaikoError::Preflight(msg) if msg.contains("no L1 headers returned"))
        );
    }

    #[test]
    fn linkage_host_rejects_checkpoint_past_origin() {
        let headers = sample_l1_header_chain(10, 12);
        let numbers = chain_numbers(&headers);
        // checkpoint at block 13 never matches any header => left over after the loop
        let stray = AnchorCheckpoint {
            block_number: 13,
            block_hash: B256::ZERO,
            state_root: B256::ZERO,
        };
        let origin_hash = headers.last().unwrap().hash_slow();
        let err = validate_l1_headers(&headers, &numbers, &[stray], origin_hash)
            .expect_err("checkpoint past origin");
        assert!(
            matches!(err, RaikoError::Preflight(msg) if msg.contains("not found in fetched L1 header chain"))
        );
    }

    #[test]
    fn linkage_host_rejects_forged_checkpoint_hash_at_matching_number() {
        let headers = sample_l1_header_chain(10, 12);
        let numbers = chain_numbers(&headers);
        let mut forged = checkpoint_for(&headers[1]);
        forged.block_hash = B256::from([0xFE; 32]); // right number, wrong hash
        let origin_hash = headers.last().unwrap().hash_slow();
        let err = validate_l1_headers(&headers, &numbers, &[forged], origin_hash)
            .expect_err("forged checkpoint hash");
        assert!(
            matches!(err, RaikoError::Preflight(msg) if msg.contains("not found in fetched L1 header chain"))
        );
    }

    #[test]
    fn linkage_host_rejects_number_mismatch_against_expected() {
        let headers = sample_l1_header_chain(10, 12);
        let bad_numbers = vec![10, 11, 13]; // last expected number disagrees with header 12
        let origin_hash = headers.last().unwrap().hash_slow();
        let err = validate_l1_headers(&headers, &bad_numbers, &[], origin_hash)
            .expect_err("number mismatch");
        assert!(matches!(err, RaikoError::Preflight(msg) if msg.contains("number mismatch")));
    }

    #[test]
    fn linkage_host_rejects_broken_parent_hash_chain() {
        let mut headers = sample_l1_header_chain(10, 12);
        headers[1].parent_hash = B256::from([0x01; 32]); // break link 10 -> 11
        let numbers = chain_numbers(&headers);
        let origin_hash = headers.last().unwrap().hash_slow();
        let err = validate_l1_headers(&headers, &numbers, &[], origin_hash)
            .expect_err("broken parent hash");
        assert!(matches!(err, RaikoError::Preflight(msg) if msg.contains("chain broken")));
    }

    #[test]
    fn linkage_host_rejects_origin_hash_mismatch() {
        let headers = sample_l1_header_chain(10, 12);
        let numbers = chain_numbers(&headers);
        let err = validate_l1_headers(&headers, &numbers, &[], B256::from([0x07; 32]))
            .expect_err("origin hash mismatch");
        assert!(
            matches!(err, RaikoError::Preflight(msg) if msg.contains("origin block hash mismatch"))
        );
    }

    #[test]
    fn linkage_host_does_not_check_first_header_parent_hash() {
        // DIVERGENCE(parity) P-3: validate_l1_headers skips the parent_hash check for header[0]
        // (previous_hash starts as None). However, mutating header[0].parent_hash changes its
        // hash_slow() output, which then causes the parent_hash check for header[1] to fail.
        // This test pins the actual observable effect: a garbage first-ancestor parent_hash
        // propagates as a broken link at 10 -> 11, not as a direct first-header rejection.
        let mut headers = sample_l1_header_chain(10, 12);
        headers[0].parent_hash = B256::from([0xDE; 32]); // garbage first parent; changes header[0] hash
        let numbers = chain_numbers(&headers);
        let origin_hash = headers.last().unwrap().hash_slow();
        let err = validate_l1_headers(&headers, &numbers, &[], origin_hash)
            .expect_err("corrupted first-header parent_hash propagates as broken link");
        assert!(matches!(err, RaikoError::Preflight(msg) if msg.contains("chain broken")));
    }
}
