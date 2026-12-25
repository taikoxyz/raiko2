//! Deterministic Etna acceptance context for the native PoC.

use super::{input::verify_owned_consensus, ConsensusParameters, EtnaExecutionWitnesses};
use alethia_reth_block::config::TaikoEvmConfig;
use alethia_reth_chainspec::{spec::TaikoDevnetConfigExt, TAIKO_DEVNET};
use alloy_consensus::Header;
use alloy_primitives::{b256, keccak256, Address, B256, U256};
use anyhow::{bail, ensure, Context, Result};
use etna_core::{
    domain::DeploymentDomain,
    extra_data::ExtraData,
    l1_header::L1HeaderView,
    params::{ChainParams, UINT48_MAX},
    types::GenerationRecord,
};
use raiko2_primitives::{
    ExecutionWitness, WitnessStateNode, TAIKO_DEVNET_CHAIN_ID, TAIKO_HOODI_DEVNET,
    TAIKO_HOODI_DEVNET_CHAIN_ID,
};
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::{
    anchor::CONTEXT_INBOX_SLOTS,
    consensus::{authenticate_origin, reference_origin, reference_origin_slots},
    input::ConsensusRangeInput,
    l1_history::L1HistoryLimits,
    range::RangeProjectionContext,
};
use raiko2_stateless::read_storage_batch_with_witness_resources;
use std::{collections::BTreeMap, sync::Arc};
use tendermint::Time;

const IMPLEMENTATION_SLOT: B256 =
    b256!("360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc");
const DEVNET_BLOCK_GAS_LIMIT: u64 = 45_000_000;
pub(super) const DEVNET_MAX_BLOCK_BYTES: usize = 2_097_152;

/// Execution/profile constants and operator budgets, plus statement-bound deployment words.
///
/// Domain preimages must match the statement accepted by L1; deserialization does not authenticate
/// them. Resource budgets and execution implementation are selected outside the proving request.
#[derive(Clone, Debug)]
pub struct EtnaAcceptancePolicy {
    /// Existing deployment parameters, including any trusted switch implementation constants.
    pub chain: ChainParams,
    /// Trusted L2 SignalService proxy address for switch-start implementation proofs.
    pub signal_service_proxy: Address,
    /// Maximum covered blocks supplied by operator configuration.
    pub max_blocks: usize,
    /// Maximum private envelope bytes, independently of the fixed 124,000-byte execution item cap.
    pub max_envelope_bytes: usize,
    /// Maximum original native block protobuf bytes.
    pub max_block_bytes: usize,
    /// Maximum standalone native certificate protobuf bytes.
    pub max_commit_bytes: usize,
    /// Trusted history witness budgets.
    pub history_limits: L1HistoryLimits,
}

impl EtnaAcceptancePolicy {
    /// Builds the devnet PoC profile with a caller-supplied block budget.
    ///
    /// Deployment words are statement-bound; `max_blocks` is operator policy, not request data.
    ///
    /// The runtime still checks the statement digest and SGX verifier domain before signing.
    /// This profile has no production switching constants; a range starting at a nonzero S
    /// fails closed until a caller supplies a reviewed switching profile instead.
    ///
    /// # Panics
    /// Panics if `l2_chain_id` is zero.
    #[must_use]
    pub fn devnet(
        l1_chain_id: U256,
        l2_chain_id: u64,
        inbox: Address,
        staking: Address,
        unsettled_limit: u64,
        max_blocks: usize,
    ) -> Self {
        Self {
            chain: ChainParams {
                l2_chain_id,
                inbox,
                staking,
                l1_chain_id,
                unsettled_limit,
                fee_recipient: Address::ZERO,
                block_gas_limit: DEVNET_BLOCK_GAS_LIMIT,
                switch: None,
            },
            signal_service_proxy: raiko2_primitives::shasta_checkpoint_store_address(l2_chain_id)
                .expect("a nonzero chain ID has a canonical SignalService proxy address"),
            max_blocks,
            max_envelope_bytes: 1_500_000,
            max_block_bytes: DEVNET_MAX_BLOCK_BYTES,
            max_commit_bytes: 524_288,
            history_limits: L1HistoryLimits {
                max_headers: 1024,
                max_proof_nodes: 65_536,
            },
        }
    }
}

/// Selects the reviewed built-in devnet EVM with Etna active for this complete range.
///
/// The internal devnet's spec does not schedule Etna, so `first_timestamp` activates it there.
/// This does not interpret an arbitrary serialized chainspec or enable unsupported production
/// staking profiles. Context predicates still validate every supplied timestamp and header.
///
/// # Errors
/// Rejects unsupported chain IDs or an invalid built-in Etna activation override.
pub fn etna_devnet_config(chain_id: u64, first_timestamp: u64) -> Result<TaikoEvmConfig> {
    let spec = match chain_id {
        TAIKO_DEVNET_CHAIN_ID => Arc::new(
            TAIKO_DEVNET
                .clone_with_devnet_etna_timestamp(first_timestamp)
                .context("invalid built-in devnet Etna activation")?,
        ),
        TAIKO_HOODI_DEVNET_CHAIN_ID => TAIKO_HOODI_DEVNET.clone(),
        _ => bail!("Etna PoC supports only the built-in devnet profiles, not chain {chain_id}"),
    };
    Ok(TaikoEvmConfig::new(spec))
}

/// Verifies the native Etna relation and all retained deterministic acceptance predicates.
///
/// The domain, p/h and endpoint identities come directly from the exact requested statement.
/// L1 recomputes these public words when accepting a landing; this function does not turn
/// deserialized context or an enclave RPC answer into independent authority. Q's original raw
/// header must open the statement's Q identity. Origin/config/max-age and per-anchor context
/// come from existing MPT witnesses under Q or an ordinarily authenticated EL/direct-Q root.
/// The p-only anchor exception supplies committee inputs only, never these context predicates.
///
/// Stock `app_hash`, proposer priority and wall-clock admission remain outside the guest statement.
/// This checks only the standalone QCs required by the landing rule. The SGX runtime uses
/// `verify_sgx_range_input_acceptance` to additionally authenticate each embedded LastCommit.
///
/// # Errors
/// Rejects any native component, trusted-policy, public-word, origin/storage, timestamp/age,
/// generation/backpressure, supported-rules/stop, gas/mix-hash or switch-implementation failure.
pub fn verify_range_input_acceptance(
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    config: &TaikoEvmConfig,
    policy: &EtnaAcceptancePolicy,
) -> Result<B256> {
    verify_acceptance::<false>(input, source, execution_witnesses, config, policy)
}

/// Applies the SGX signing policy to the same landing statement as [`verify_range_input_acceptance`].
/// The enclave selects this entry point unconditionally, independently of the request.
///
/// # Errors
/// Rejects any failure of the common checks or of an embedded predecessor certificate.
#[cfg(not(target_os = "zkvm"))]
pub fn verify_sgx_range_input_acceptance(
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    config: &TaikoEvmConfig,
    policy: &EtnaAcceptancePolicy,
) -> Result<B256> {
    verify_acceptance::<true>(input, source, execution_witnesses, config, policy)
}

fn verify_acceptance<const VERIFY_EMBEDDED_COMMITS: bool>(
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    execution_witnesses: EtnaExecutionWitnesses<'_>,
    config: &TaikoEvmConfig,
    policy: &EtnaAcceptancePolicy,
) -> Result<B256> {
    let shared_state_nodes = execution_witnesses.shared_state_nodes;
    policy.chain.validate()?;
    ensure!(
        !input.range.blocks.is_empty() && input.range.blocks.len() <= policy.max_blocks,
        "Etna acceptance range exceeds trusted block budget"
    );
    let statement = input.range.statement.as_statement();
    ensure!(
        statement.l1_chain_id == policy.chain.l1_chain_id
            && statement.l2_chain_id == U256::from(policy.chain.l2_chain_id)
            && statement.inbox == policy.chain.inbox,
        "Etna statement deployment differs from acceptance policy"
    );
    let generation = protocol_u48(statement.generation, "generation")?;
    let parent_height = protocol_u48(statement.input.parent_height, "parent height")?;
    let last_height = protocol_u48(statement.input.last_height, "last height")?;
    ensure!(
        parent_height < last_height,
        "invalid Etna acceptance endpoints"
    );
    let reference_number = protocol_u48(
        statement.input.l1_reference_block_number,
        "reference number",
    )?;
    let reference = L1HeaderView::from_raw(&input.range.l1_history.reference_header)?;
    ensure!(
        reference.number() == reference_number
            && reference.hash() == statement.l1_reference_block_hash,
        "Etna acceptance reference header identity mismatch"
    );
    // Only Q is read before the native composer: its identity is already the statement's exact
    // public reference. No p-anchor alternative is used to bootstrap ordinary context authority.
    let slots: Vec<_> = reference_origin_slots(generation)
        .into_iter()
        .map(|slot| (policy.chain.inbox, U256::from_be_bytes(slot.0)))
        .collect();
    let words = read_storage_batch_with_witness_resources(
        reference.state_root(),
        &slots,
        &input.consensus.reference_state,
        shared_state_nodes,
    )?;
    let (origin_words, genesis_height) = reference_origin(generation, &words)?;
    let origin_height = protocol_u48(origin_words[0], "generation origin height")?;
    let origin = authenticate_origin(
        origin_words,
        origin_height,
        &input.consensus.origin_fallback_keys,
    )?;
    ensure!(
        reference.number() >= origin.l1_number,
        "Etna reference precedes L1 origin"
    );
    let context = RangeProjectionContext {
        domain: DeploymentDomain {
            l1_chain_id: statement.l1_chain_id,
            l2_chain_id: statement.l2_chain_id,
            inbox: statement.inbox,
            generation,
        },
        origin_height,
        parent_height,
        last_height,
        parent_el_hash: statement.parent_hash,
        parent_comet_hash: statement.parent_comet_hash,
        last_el_hash: statement.input.last_block_hash,
        last_comet_hash: statement.input.last_comet_hash,
        max_blocks: policy.max_blocks,
        max_envelope_bytes: policy.max_envelope_bytes,
    };
    let parameters = ConsensusParameters {
        staking: policy.chain.staking,
        max_uncheckpointed: policy.chain.unsettled_limit,
        max_block_bytes: policy.max_block_bytes,
        max_commit_bytes: policy.max_commit_bytes,
    };
    let digest = verify_owned_consensus::<VERIFY_EMBEDDED_COMMITS>(
        input,
        source,
        &context,
        execution_witnesses,
        policy.history_limits,
        config,
        &parameters,
    )?;
    // The same immutable raw anchor bytes below have now passed ordinary EL/direct-Q history
    // verification and exact EL root binding in the native composer. No second history mode or
    // advisory decoded AnchorState is introduced.
    let anchors = authenticated_anchor_contexts(input, shared_state_nodes, policy.chain.inbox)?;
    let mut parent = &input.range.parent_execution_header;
    for block in &input.range.blocks {
        let anchor_number = ExtraData::decode(block.execution_header.extra_data.as_ref())?.anchor;
        let anchor = anchors
            .get(&anchor_number)
            .context("missing ordinarily authenticated Etna anchor context")?;
        verify_header_context(
            &block.execution_header,
            parent,
            block.comet_header.time,
            anchor,
            &origin,
            generation,
            policy.chain.unsettled_limit,
            policy.chain.block_gas_limit,
        )?;
        parent = &block.execution_header;
    }
    if parent_height == genesis_height && genesis_height != 0 {
        let switch = policy
            .chain
            .switch
            .as_ref()
            .context("missing trusted Etna switching profile at S")?;
        let parent = &input.range.parent_execution_header;
        ensure!(
            parent.timestamp < switch.fork_timestamp,
            "Etna switching origin timestamp reaches fork time"
        );
        ensure!(
            !policy.signal_service_proxy.is_zero(),
            "missing trusted L2 SignalService proxy address"
        );
        let execution = execution_witnesses
            .blocks
            .first()
            .context("missing Etna switch-start witness")?;
        let values = read_storage_batch_with_witness_resources(
            parent.state_root,
            &[
                (
                    policy.signal_service_proxy,
                    U256::from_be_bytes(IMPLEMENTATION_SLOT.0),
                ),
                (
                    policy.chain.staking,
                    U256::from_be_bytes(IMPLEMENTATION_SLOT.0),
                ),
            ],
            &execution.witness,
            shared_state_nodes,
        )?;
        verify_implementation_word(values[0], switch.signal_service_implementation)?;
        verify_implementation_word(values[1], switch.staking_implementation)?;
    }
    Ok(digest)
}

fn protocol_u48(word: U256, field: &str) -> Result<u64> {
    let value = u64::try_from(word).with_context(|| format!("Etna {field} exceeds uint48"))?;
    ensure!(value <= UINT48_MAX, "Etna {field} exceeds uint48");
    Ok(value)
}

#[derive(Clone, Copy, Debug)]
struct Rules {
    active: u64,
    next: u64,
    time: u64,
    stop: u64,
}
impl Rules {
    fn decode(word: U256) -> Result<Self> {
        ensure!(
            (word >> 192usize).is_zero(),
            "noncanonical Etna rules schedule word"
        );
        let field = |offset| {
            protocol_u48(
                (word >> offset) & U256::from(UINT48_MAX),
                "rules schedule field",
            )
        };
        Ok(Self {
            active: field(0usize)?,
            next: field(48usize)?,
            time: field(96usize)?,
            stop: field(144usize)?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct AnchorContext {
    number: u64,
    timestamp: u64,
    generation: U256,
    checkpoint: u64,
    rules: Rules,
}

fn authenticated_anchor_contexts(
    input: &ConsensusRangeInput<ExecutionWitness>,
    shared: &[WitnessStateNode],
    inbox: Address,
) -> Result<BTreeMap<u64, AnchorContext>> {
    let mut result = BTreeMap::new();
    for anchor in &input.range.l1_history.anchors {
        let header = L1HeaderView::from_raw(&anchor.raw_header)?;
        let resource = input
            .consensus
            .anchors
            .binary_search_by_key(&header.number(), |resource| resource.anchor_number)
            .ok()
            .and_then(|index| input.consensus.anchors.get(index))
            .context("missing ordinary Etna anchor storage witness")?;
        let words = read_storage_batch_with_witness_resources(
            header.state_root(),
            &CONTEXT_INBOX_SLOTS.map(|slot| (inbox, U256::from(slot))),
            &resource.witness,
            shared,
        )?;
        result.insert(
            header.number(),
            AnchorContext {
                number: header.number(),
                timestamp: header.timestamp(),
                generation: words[0],
                checkpoint: protocol_u48(words[1], "checkpoint height")?,
                rules: Rules::decode(words[2])?,
            },
        );
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn verify_header_context(
    header: &Header,
    parent: &Header,
    time: Time,
    anchor: &AnchorContext,
    origin: &GenerationRecord,
    generation: u64,
    unsettled_limit: u64,
    gas_limit: u64,
) -> Result<()> {
    ensure!(
        anchor.number >= origin.l1_number,
        "Etna anchor is below generation L1 origin"
    );
    ensure!(
        anchor.generation == U256::from(generation),
        "Etna anchor generation mismatch"
    );
    let unsettled = header
        .number
        .checked_sub(anchor.checkpoint)
        .context("Etna anchor checkpoint is above block height")?;
    ensure!(
        unsettled <= unsettled_limit,
        "Etna block exceeds unsettled limit U"
    );
    let bft_seconds =
        u64::try_from(time.unix_timestamp()).context("Etna Comet time is negative")?;
    if header.number == origin.start_height + 1 {
        ensure!(
            time.unix_timestamp_nanos() == i128::from(origin.l1_timestamp) * 1_000_000_000,
            "Etna initial Comet time differs from generation origin"
        );
    }
    let expected_time = parent
        .timestamp
        .checked_add(1)
        .context("Etna parent timestamp overflow")?
        .max(bft_seconds)
        .max(anchor.timestamp);
    ensure!(
        header.timestamp == expected_time,
        "Etna execution timestamp differs from exact parent/Comet/anchor maximum"
    );
    let age = header
        .timestamp
        .checked_sub(anchor.timestamp)
        .context("Etna timestamp precedes anchor")?;
    ensure!(
        age <= origin.max_anchor_age,
        "Etna anchor exceeds maximum age"
    );
    let selected = if header.timestamp >= anchor.rules.time {
        anchor.rules.next
    } else {
        anchor.rules.active
    };
    ensure!(
        selected == 0,
        "Etna selected ruleset is unsupported by this image"
    );
    ensure!(
        anchor.rules.stop == 0 || parent.timestamp < anchor.rules.stop,
        "Etna parent timestamp reaches planned stop"
    );
    ensure!(
        header.gas_limit == gas_limit,
        "Etna block gas limit differs from trusted profile"
    );
    ensure!(
        header.mix_hash == expected_mix_hash(parent.difficulty, header.number),
        "Etna block mix hash mismatch"
    );
    Ok(())
}

fn expected_mix_hash(parent_difficulty: U256, height: u64) -> B256 {
    let mut words = [0u8; 64];
    words[..32].copy_from_slice(&parent_difficulty.to_be_bytes::<32>());
    words[32..].copy_from_slice(&U256::from(height).to_be_bytes::<32>());
    keccak256(words)
}

fn verify_implementation_word(value: U256, expected: Address) -> Result<()> {
    ensure!(
        (value >> 160usize).is_zero() && Address::from_word(B256::from(value)) == expected,
        "Etna switch-start proxy implementation mismatch or noncanonical address word"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
