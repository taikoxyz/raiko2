//! Compares Shasta source derivation with taiko-mono and feeds the expected block plans to the
//! native guest entrypoint. The execution stub assembles headers, and parent storage reads and L1
//! ancestry use fixtures. The guest must refuse proposals outside its supported fork and shape.
#![allow(missing_docs)]

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

use alethia_reth_block::config::TaikoNextBlockEnvAttributes;
use alethia_reth_chainspec::{
    hardfork::{TaikoHardfork, TaikoHardforks},
    spec::TaikoChainSpec,
};
use alethia_reth_consensus::validation::{ANCHOR_V1_V2_GAS_LIMIT, ANCHOR_V3_V4_GAS_LIMIT};
use alloy_consensus::{Header, SignableTransaction, TxEip1559};
use alloy_eips::eip4844::{builder::SidecarBuilder, Blob, BYTES_PER_BLOB};
use alloy_hardforks::ForkCondition;
use alloy_primitives::{
    aliases::{U24, U48},
    hex, keccak256, Address, Bytes, TxKind, B256, U256,
};
use alloy_sol_types::{sol, SolCall};
use anyhow::{bail, ensure, Context, Result};
use raiko2_guest_common::{
    prove_shasta_proposal_with_reconstructor_and_parent_reader, ShastaBlockReconstruction,
    ShastaParentStorageRead,
};
use raiko2_primitives::{
    blob::{blob_to_commitment, commitment_to_version_hash, util::blob_to_proof_of_equivalence},
    builtin_taiko_chain_spec, shasta_checkpoint_storage_slots, shasta_checkpoint_store_address,
    shasta_taiko_l2_address, StatelessInput, SupportedChainSpecs, WitnessHeader,
};
use raiko2_primitives_shasta::GuestInput;
use raiko2_protocol::InputDataSource;
use raiko2_protocol_shasta::{
    libhash::hash_proposal,
    shasta::{
        calculate_shasta_difficulty, constants::UNZEN_DERIVATION_SOURCE_MAX_BLOCKS,
        encode_extra_data, encode_transactions, manifest::DerivationSourceManifest,
        prepare_source_manifest_with_max_blocks, BlobCoder, DerivationSource, ParentBlockContext,
        Proposal, ProposalMetadata, SourceDerivationError,
    },
    TaikoManifest,
};
use raiko2_stateless::FilteredBlockExecutionOutcome;
use reth_ethereum_primitives::{Block, BlockBody, TransactionSigned};
use reth_primitives_traits::RecoveredBlock;
use serde_json::{json, Value};
use taiko_client_protocol::FixedKSigner;

const VECTORS_DIR_ENV: &str = "TAIKO_DERIVATION_VECTORS_DIR";
const BOUNDARY_FILE: &str = "boundary_cases.json";
const BOUNDARY_CASES: usize = 151;
const MODEL_FILE: &str = "expected.json";
const MODEL_CASES: usize = 214;
const ANCHOR_BLOCK_STATE_SLOT: u64 = 256;
const BASE_FEE: u64 = 1;
const MAX_L1_CHAIN: u64 = 100_000;

sol! {
    struct AnchorV4Checkpoint {
        uint48 blockNumber;
        bytes32 blockHash;
        bytes32 stateRoot;
    }

    function anchorV4(AnchorV4Checkpoint _checkpoint) external;
}

/// Why the guest refuses a case that the driver derivation still defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ProverScope {
    /// Inbox-shaped and post-Unzen: the guest must accept the expected plan.
    Accepted,
    /// No sources, hence no L2 blocks (the activation proposal): nothing to prove.
    NoBlocks,
    /// The proposal or a derived block predates Unzen; the guest proves Unzen onwards only.
    PreUnzen,
    /// The Inbox always ends a proposal with the proposer's normal source.
    FinalSourceForced,
    /// The Inbox emits forced sources followed by exactly one normal source.
    NonFinalNormalSource,
}

impl ProverScope {
    const fn refusal(self) -> &'static str {
        match self {
            Self::Accepted => "",
            Self::NoBlocks => "GuestInput must contain at least one witness",
            Self::PreUnzen => "must be at or after Unzen activation",
            Self::FinalSourceForced => "last Shasta derivation source must be a normal source",
            Self::NonFinalNormalSource => "only the final source may be normal",
        }
    }
}

struct CaseSource {
    forced: bool,
    has_blobs: bool,
    offset: u64,
    /// `None` stands for blob content that the Shasta blob codec cannot decode.
    payload: Option<Vec<u8>>,
}

struct Case {
    name: String,
    chain_id: u64,
    proposal_timestamp: u64,
    origin_block_number: u64,
    proposer: Address,
    proposal_id: u64,
    basefee_sharing_pctg: u8,
    parent: ParentBlockContext,
    sources: Vec<CaseSource>,
}

struct Chain {
    spec: Arc<TaikoChainSpec>,
    shasta: u64,
    unzen: ForkCondition,
}

/// Production-encoded source inputs: the proposal's sources and the host data the guest reads.
struct Sources {
    proposal: Vec<DerivationSource>,
    data: Vec<InputDataSource>,
}

/// Commitment and proof-of-equivalence per blob; corpus payloads repeat across cases.
#[derive(Default)]
struct Kzg(HashMap<B256, ([u8; 48], [u8; 48])>);

impl Kzg {
    fn commit(&mut self, blob: &[u8]) -> Result<([u8; 48], [u8; 48])> {
        let key = keccak256(blob);
        if let Some(entry) = self.0.get(&key) {
            return Ok(*entry);
        }
        let commitment = blob_to_commitment(blob)?;
        let proof = blob_to_proof_of_equivalence(blob, &commitment)?;
        self.0.insert(key, (commitment, proof));
        Ok((commitment, proof))
    }
}

fn number(value: &Value, field: &str) -> Result<u64> {
    value[field]
        .as_u64()
        .with_context(|| format!("missing u64 {field}"))
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .with_context(|| format!("missing string {field}"))
}

fn flag(value: &Value, field: &str) -> Result<bool> {
    value[field]
        .as_bool()
        .with_context(|| format!("missing bool {field}"))
}

fn corpus(file: &str, count: usize) -> Result<Vec<Value>> {
    let dir = std::env::var_os(VECTORS_DIR_ENV)
        .map(PathBuf::from)
        .with_context(|| {
            format!("set {VECTORS_DIR_ENV} to taiko-mono's testdata/derivation_vectors")
        })?;
    read_corpus(dir.join(file), Some(count))
}

fn read_corpus(path: PathBuf, count: Option<usize>) -> Result<Vec<Value>> {
    let file = path.display();
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("read derivation corpus {}", path.display()))?;
    let corpus: Value = serde_json::from_str(&contents)?;
    ensure!(corpus["schema_version"] == 1, "{file}: unsupported schema");
    let cases = corpus["cases"]
        .as_array()
        .context("cases must be an array")?;
    ensure!(!cases.is_empty(), "{file}: missing cases");
    if let Some(count) = count {
        ensure!(
            cases.len() == count,
            "{file}: {} cases, expected {count}",
            cases.len()
        );
    }
    let mut names = HashSet::new();
    for case in cases {
        let name = text(case, "name")?;
        ensure!(
            !name.is_empty() && names.insert(name),
            "{file}: empty or duplicate case {name}"
        );
        ensure!(
            case["expected"].is_object(),
            "{file}: case {name} has no expected outputs"
        );
    }
    Ok(cases.clone())
}

impl Case {
    fn parse(case: &Value) -> Result<Self> {
        let proposal = &case["proposal"];
        let parent = &case["parent"];
        let sources = case["sources"]
            .as_array()
            .context("sources")?
            .iter()
            .map(|source| {
                Ok(CaseSource {
                    forced: flag(source, "is_forced_inclusion")?,
                    has_blobs: flag(source, "has_blobs")?,
                    offset: number(source, "offset")?,
                    payload: source["payload_hex"]
                        .as_str()
                        .map(hex::decode)
                        .transpose()?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            name: text(case, "name")?.to_owned(),
            chain_id: number(case, "chain_id")?,
            proposal_timestamp: number(proposal, "timestamp")?,
            origin_block_number: number(proposal, "origin_block_number")?,
            proposer: text(proposal, "proposer")?.parse()?,
            proposal_id: number(proposal, "proposal_id")?,
            basefee_sharing_pctg: number(proposal, "basefee_sharing_pctg")?.try_into()?,
            parent: ParentBlockContext {
                timestamp: number(parent, "timestamp")?,
                gas_limit: number(parent, "gas_limit")?,
                block_number: number(parent, "number")?,
                anchor_block_number: number(parent, "anchor_block_number")?,
            },
            sources,
        })
    }

    const fn meta(&self) -> ProposalMetadata {
        ProposalMetadata {
            proposal_timestamp: self.proposal_timestamp,
            origin_block_number: self.origin_block_number,
            proposer: self.proposer,
            chain_id: self.chain_id,
        }
    }

    fn sources(&self, kzg: &mut Kzg) -> Result<Sources> {
        let mut proposal = Vec::with_capacity(self.sources.len());
        let mut data = Vec::with_capacity(self.sources.len());
        for (index, input) in self.sources.iter().enumerate() {
            let mut source = DerivationSource {
                isForcedInclusion: input.forced,
                ..Default::default()
            };
            source.blobSlice.offset = U24::try_from(input.offset)?;
            source.blobSlice.timestamp = U48::try_from(index as u64 + 1)?;
            let mut host = InputDataSource {
                is_forced_inclusion: input.forced,
                ..Default::default()
            };
            // A blob-less source has no payload bound to the proposal, so the host supplies none.
            if input.has_blobs {
                for blob in source_blobs(input) {
                    let (commitment, proof) = kzg.commit(&blob)?;
                    source
                        .blobSlice
                        .blobHashes
                        .push(commitment_to_version_hash(&commitment));
                    host.blob_commitments.push(commitment.to_vec());
                    host.blob_proofs.push(proof.to_vec());
                    host.tx_data_from_blob.push(blob);
                }
            }
            proposal.push(source);
            data.push(host);
        }
        Ok(Sources { proposal, data })
    }
}

impl Chain {
    fn new(chain_id: u64) -> Result<Self> {
        let spec = builtin_taiko_chain_spec(chain_id)?;
        let ForkCondition::Timestamp(shasta) = spec.taiko_fork_activation(TaikoHardfork::Shasta)
        else {
            bail!("chain {chain_id}: Shasta must activate by timestamp");
        };
        let unzen = spec.taiko_fork_activation(TaikoHardfork::Unzen);
        Ok(Self {
            spec,
            shasta,
            unzen,
        })
    }

    /// Alethia's anchor gas rule keys on Pacaya's block activation; mainnet and Hoodi fixtures
    /// use small parent numbers, which predate it.
    fn anchor_gas_limit(&self, block_number: u64) -> u64 {
        if self.spec.is_pacaya_active_at_block(block_number) {
            ANCHOR_V3_V4_GAS_LIMIT
        } else {
            ANCHOR_V1_V2_GAS_LIMIT
        }
    }
}

fn source_blobs(source: &CaseSource) -> Vec<Vec<u8>> {
    let Some(bytes) = &source.payload else {
        // A nonzero byte past a zero-length header fails the Shasta blob codec.
        let mut raw = vec![0u8; BYTES_PER_BLOB];
        raw[6] = 2;
        return vec![raw];
    };
    let mut blobs: Vec<Vec<u8>> = SidecarBuilder::<BlobCoder>::from_slice(bytes)
        .take()
        .into_iter()
        .map(|blob| blob.to_vec())
        .collect();
    if blobs.is_empty() {
        blobs.push(vec![0u8; BYTES_PER_BLOB]);
    }
    blobs
}

/// Extraction before metadata validation. `prepare_source_manifest_with_max_blocks` fuses this
/// step with validation, so its guards are restated around raiko2's pinned production codec.
/// The corpus counts the forced-source cardinality rule as extraction; raiko2 applies it next.
fn extract(source: &DerivationSource, host: &InputDataSource) -> Result<DerivationSourceManifest> {
    let offset = source.blobSlice.offset.to::<usize>();
    if source.blobSlice.blobHashes.is_empty() || offset > BYTES_PER_BLOB - 64 {
        return Ok(DerivationSourceManifest::default());
    }
    let blobs = host
        .tx_data_from_blob
        .iter()
        .map(|raw| Blob::try_from(raw.as_slice()))
        .collect::<Result<Vec<_>, _>>()?;
    let Some(decoded) = BlobCoder::decode_blobs(&blobs) else {
        return Ok(DerivationSourceManifest::default());
    };
    let manifest = DerivationSourceManifest::decompress_and_decode_with_max_blocks(
        &decoded.concat(),
        offset,
        UNZEN_DERIVATION_SOURCE_MAX_BLOCKS,
    )
    .unwrap_or_default();
    if source.isForcedInclusion && manifest.blocks.len() != 1 {
        return Ok(DerivationSourceManifest::default());
    }
    Ok(manifest)
}

/// Outputs of the guest's per-source derivation loop, projected onto the corpus schema.
fn derive(case: &Case, chain: &Chain, sources: &Sources) -> Result<Value> {
    let mut parent = case.parent;
    let mut extracted = Vec::new();
    let mut counts = Vec::new();
    let mut blocks = Vec::new();
    let mut headers = Vec::new();
    let extra_data = encode_extra_data(case.basefee_sharing_pctg, case.proposal_id);
    for ((source, host), input) in sources
        .proposal
        .iter()
        .zip(&sources.data)
        .zip(&case.sources)
    {
        extracted.push(hex::encode(alloy_rlp::encode(extract(source, host)?)));
        if let (false, Some(payload)) = (input.has_blobs, &input.payload) {
            // The driver ignores an unbound payload; the guest refuses one supplied by the host.
            let unbound = InputDataSource {
                tx_data_from_calldata: payload.clone(),
                ..Default::default()
            };
            let refused = prepare_source_manifest_with_max_blocks(
                source,
                Some(&unbound),
                parent,
                case.meta(),
                chain.shasta,
                UNZEN_DERIVATION_SOURCE_MAX_BLOCKS,
            );
            ensure!(
                refused.as_ref().err() == Some(&SourceDerivationError::InlinePayloadUnsupported),
                "unbound payload was not refused: {refused:?}"
            );
        }
        let manifest = prepare_source_manifest_with_max_blocks(
            source,
            Some(host),
            parent,
            case.meta(),
            chain.shasta,
            UNZEN_DERIVATION_SOURCE_MAX_BLOCKS,
        )?;
        counts.push(manifest.blocks.len());
        for block in manifest.blocks {
            // Same progression as the guest's derive_expected_shasta_blocks.
            parent = ParentBlockContext {
                timestamp: block.timestamp,
                gas_limit: block.gas_limit.saturating_add(ANCHOR_V3_V4_GAS_LIMIT),
                block_number: parent.block_number + 1,
                anchor_block_number: block.anchor_block_number,
            };
            let transactions = hex::encode(encode_transactions(&block.transactions));
            blocks.push(json!({
                "number": parent.block_number,
                "timestamp": block.timestamp,
                "coinbase": hex::encode(block.coinbase),
                "anchor_block_number": block.anchor_block_number,
                "gas_limit": block.gas_limit,
                "transactions_rlp_hex": transactions,
                "is_forced_inclusion": source.isForcedInclusion,
            }));
            headers.push(json!({
                "gas_limit": parent.gas_limit,
                "extra_data_hex": hex::encode(&extra_data),
                "anchor_block_number": block.anchor_block_number,
                "transactions_rlp_hex": transactions,
                "anchor_first": true,
            }));
        }
    }
    Ok(json!({
        "source_block_counts": counts,
        "extracted_manifests_rlp_hex": extracted,
        "blocks": blocks,
        "headers": headers,
        "next_parent": {
            "number": parent.block_number,
            "timestamp": parent.timestamp,
            "gas_limit": parent.gas_limit,
            "anchor_block_number": parent.anchor_block_number,
        },
    }))
}

/// Classify from the case shape alone, in the order the guest checks.
fn prover_scope(case: &Case, chain: &Chain, expected: &Value) -> Result<ProverScope> {
    let blocks = expected["blocks"].as_array().context("expected blocks")?;
    if blocks.is_empty() {
        return Ok(ProverScope::NoBlocks);
    }
    let mut timestamps = vec![case.proposal_timestamp];
    for block in blocks {
        timestamps.push(number(block, "timestamp")?);
    }
    if !timestamps
        .iter()
        .all(|&ts| chain.unzen.active_at_timestamp(ts))
    {
        return Ok(ProverScope::PreUnzen);
    }
    let (last, prefix) = case
        .sources
        .split_last()
        .context("blocks without sources")?;
    if last.forced {
        return Ok(ProverScope::FinalSourceForced);
    }
    if prefix.iter().any(|source| !source.forced) {
        return Ok(ProverScope::NonFinalNormalSource);
    }
    Ok(ProverScope::Accepted)
}

struct HeaderPlan {
    timestamp: u64,
    beneficiary: Address,
    gas_limit: u64,
    extra_data: Bytes,
    mix_hash: B256,
}

/// Shared by the canonical witness and the execution stub, so they differ only where the guest's
/// own derivation differs from the plan: transactions, number and parent linkage.
fn assemble_block(
    parent: &WitnessHeader,
    plan: HeaderPlan,
    number: u64,
    transactions: Vec<TransactionSigned>,
) -> Block {
    Block {
        header: Header {
            parent_hash: parent.hash,
            number,
            timestamp: plan.timestamp,
            beneficiary: plan.beneficiary,
            gas_limit: plan.gas_limit,
            extra_data: plan.extra_data,
            mix_hash: plan.mix_hash,
            base_fee_per_gas: Some(BASE_FEE),
            ..Default::default()
        },
        body: BlockBody {
            transactions,
            ommers: Vec::new(),
            withdrawals: None,
        },
    }
}

fn execution_stub(request: ShastaBlockReconstruction<'_>) -> Result<FilteredBlockExecutionOutcome> {
    let parent = request
        .ancestor_headers
        .last()
        .context("missing parent header")?;
    let env: TaikoNextBlockEnvAttributes = request.block_env;
    let plan = HeaderPlan {
        timestamp: env.timestamp,
        beneficiary: env.suggested_fee_recipient,
        gas_limit: env.gas_limit,
        extra_data: env.extra_data,
        mix_hash: env.prev_randao,
    };
    let mut transactions = vec![request.anchor_tx.into_inner()];
    transactions.extend(request.transactions);
    let senders = vec![Address::ZERO; transactions.len()];
    let block = assemble_block(parent, plan, parent.number + 1, transactions);
    Ok(FilteredBlockExecutionOutcome {
        filtered_block: RecoveredBlock::new_unhashed(block, senders),
        execution_result: Default::default(),
        hashed_state: Default::default(),
    })
}

/// Deterministic L1 headers: a linked chain over `range`, unlinked headers elsewhere.
struct L1Headers {
    chain: Vec<Header>,
}

impl L1Headers {
    fn new(low: u64, origin: u64) -> Result<Self> {
        ensure!(origin - low <= MAX_L1_CHAIN, "L1 ancestor window too large");
        let mut chain: Vec<Header> = Vec::new();
        for number in low..=origin {
            let parent_hash = chain.last().map_or(B256::ZERO, Header::hash_slow);
            chain.push(Self::header(number, parent_hash));
        }
        Ok(Self { chain })
    }

    fn header(number: u64, parent_hash: B256) -> Header {
        Header {
            number,
            parent_hash,
            state_root: B256::from(U256::from(number) + U256::from(1)),
            ..Default::default()
        }
    }

    fn get(&self, number: u64) -> Header {
        let low = self.chain[0].number;
        number
            .checked_sub(low)
            .and_then(|index| self.chain.get(usize::try_from(index).ok()?))
            .cloned()
            .unwrap_or_else(|| Self::header(number, B256::ZERO))
    }

    fn checkpoint(&self, number: u64) -> Result<AnchorV4Checkpoint> {
        let header = self.get(number);
        Ok(AnchorV4Checkpoint {
            blockNumber: number.try_into()?,
            blockHash: header.hash_slow(),
            stateRoot: header.state_root,
        })
    }
}

fn anchor_transaction(
    chain_id: u64,
    gas_limit: u64,
    checkpoint: AnchorV4Checkpoint,
) -> Result<TransactionSigned> {
    let tx = TxEip1559 {
        chain_id,
        nonce: 0,
        gas_limit,
        max_fee_per_gas: BASE_FEE.into(),
        max_priority_fee_per_gas: 0,
        to: TxKind::Call(shasta_taiko_l2_address(chain_id)?),
        value: U256::ZERO,
        access_list: Default::default(),
        input: anchorV4Call {
            _checkpoint: checkpoint,
        }
        .abi_encode()
        .into(),
    };
    let signature = FixedKSigner::golden_touch()?
        .sign_with_predefined_k(&tx.signature_hash().0)?
        .signature;
    Ok(tx.into_signed(signature).into())
}

/// Build a guest input whose witnesses follow the expected plan and check it with the guest.
fn validate_plan(case: &Case, chain: &Chain, sources: &Sources, expected: &Value) -> Result<B256> {
    let blocks = expected["blocks"].as_array().context("expected blocks")?;
    let plans = expected["headers"].as_array().context("expected headers")?;
    ensure!(
        blocks.len() == plans.len(),
        "blocks and headers differ in length"
    );
    let anchors = plans
        .iter()
        .map(|plan| number(plan, "anchor_block_number"))
        .collect::<Result<Vec<_>>>()?;
    let origin = case.origin_block_number;
    let low = anchors
        .iter()
        .copied()
        .filter(|&n| n <= origin)
        .min()
        .unwrap_or(origin);
    let l1 = L1Headers::new(low, origin)?;
    let origin_header = l1.get(origin);

    let parent_header = Header {
        number: case.parent.block_number,
        timestamp: case.parent.timestamp,
        gas_limit: case.parent.gas_limit,
        base_fee_per_gas: Some(BASE_FEE),
        ..Default::default()
    };
    let mut previous = WitnessHeader::from_header(parent_header);
    let parent_witness = previous.clone();
    let witness_spec = SupportedChainSpecs::default()
        .get_chain_spec_with_chain_id(case.chain_id)
        .with_context(|| format!("no chain spec for {}", case.chain_id))?;
    let mut witnesses = Vec::with_capacity(blocks.len());
    for (block, plan) in blocks.iter().zip(plans) {
        let block_number = number(block, "number")?;
        let checkpoint = l1.checkpoint(number(plan, "anchor_block_number")?)?;
        let anchor = anchor_transaction(
            case.chain_id,
            chain.anchor_gas_limit(block_number),
            checkpoint,
        )?;
        let candidates: Vec<TransactionSigned> =
            alloy_rlp::decode_exact(hex::decode(text(plan, "transactions_rlp_hex")?)?)?;
        let transactions = if flag(plan, "anchor_first")? {
            std::iter::once(anchor).chain(candidates).collect()
        } else {
            candidates
                .into_iter()
                .chain(std::iter::once(anchor))
                .collect()
        };
        let parent_difficulty = previous.header.as_ref().context("full parent")?.difficulty;
        let header_plan = HeaderPlan {
            timestamp: number(block, "timestamp")?,
            beneficiary: text(block, "coinbase")?.parse()?,
            gas_limit: number(plan, "gas_limit")?,
            extra_data: hex::decode(text(plan, "extra_data_hex")?)?.into(),
            mix_hash: calculate_shasta_difficulty(
                B256::from(parent_difficulty.to_be_bytes::<32>()),
                block_number,
            ),
        };
        let canonical = assemble_block(&previous, header_plan, block_number, transactions);
        previous = WitnessHeader::from_header(canonical.header.clone());
        witnesses.push(StatelessInput {
            block: canonical,
            chain_spec: witness_spec.clone(),
            ..Default::default()
        });
    }

    let proposal = Proposal {
        id: case.proposal_id.try_into()?,
        timestamp: case.proposal_timestamp.try_into()?,
        proposer: case.proposer,
        originBlockNumber: origin.try_into()?,
        originBlockHash: origin_header.hash_slow(),
        basefeeSharingPctg: case.basefee_sharing_pctg,
        sources: sources.proposal.clone(),
        ..Default::default()
    };
    let mut input = GuestInput {
        witnesses,
        taiko: TaikoManifest {
            proposal_id: case.proposal_id,
            l1_header: origin_header,
            data_sources: sources.data.clone(),
            l1_ancestor_headers: l1.chain.clone(),
            ..Default::default()
        },
        proposal_ancestor_headers: vec![parent_witness.clone()],
        ..Default::default()
    };
    input.taiko.chain_spec.chain_id = case.chain_id;
    input.taiko.chain_spec.is_taiko = true;
    input.taiko.prover_data.actual_prover = Address::repeat_byte(0x22);
    let carry = &mut input.proof_carry_data;
    carry.chain_id = case.chain_id;
    carry.transition_input.proposal_id = case.proposal_id;
    carry.transition_input.proposal_hash = hash_proposal(&proposal);
    carry.transition_input.parent_proposal_hash = proposal.parentProposalHash;
    carry.transition_input.parent_block_hash = parent_witness.hash;
    carry.transition_input.actual_prover = input.taiko.prover_data.actual_prover;
    carry.transition_input.transition.proposer = case.proposer;
    carry.transition_input.transition.timestamp = case.proposal_timestamp;
    carry.transition_input.checkpoint.blockNumber = previous.number.try_into()?;
    carry.transition_input.checkpoint.blockHash = previous.hash;
    carry.transition_input.checkpoint.stateRoot = previous
        .header
        .as_ref()
        .map_or(B256::ZERO, |h| h.state_root);
    input.taiko.proposal_event.proposal = proposal;

    let anchor_address = shasta_taiko_l2_address(case.chain_id)?;
    let checkpoint_store = shasta_checkpoint_store_address(case.chain_id)?;
    let parent_anchor = case.parent.anchor_block_number;
    let parent_checkpoint = l1.checkpoint(parent_anchor)?;
    let (hash_slot, root_slot) = shasta_checkpoint_storage_slots(parent_anchor);
    let read_parent = |read: ShastaParentStorageRead<'_>| -> Result<U256> {
        match (read.address, read.slot) {
            (address, slot)
                if address == anchor_address && slot == U256::from(ANCHOR_BLOCK_STATE_SLOT) =>
            {
                Ok(U256::from(parent_anchor))
            }
            (address, slot) if address == checkpoint_store && slot == hash_slot => {
                Ok(U256::from_be_bytes(parent_checkpoint.blockHash.0))
            }
            (address, slot) if address == checkpoint_store && slot == root_slot => {
                Ok(U256::from_be_bytes(parent_checkpoint.stateRoot.0))
            }
            (address, slot) => bail!("unexpected parent storage read {address} slot {slot}"),
        }
    };
    prove_shasta_proposal_with_reconstructor_and_parent_reader(&input, execution_stub, read_parent)
}

fn error_chain_contains(err: &anyhow::Error, expected: &str) -> bool {
    err.chain()
        .any(|cause| cause.to_string().contains(expected))
}

/// Check one case against `expected` (the case's own expectations unless mutated).
fn check_case(case: &Value, expected: &Value, kzg: &mut Kzg) -> Result<ProverScope> {
    let input = Case::parse(case)?;
    let chain = Chain::new(input.chain_id)?;
    let sources = input.sources(kzg)?;
    let derived = derive(&input, &chain, &sources)?;
    ensure!(
        derived == *expected,
        "derived outputs differ\nactual:   {derived}\nexpected: {expected}"
    );
    let scope = prover_scope(&input, &chain, expected)?;
    match (scope, validate_plan(&input, &chain, &sources, expected)) {
        (ProverScope::Accepted, Ok(_)) => {}
        (ProverScope::Accepted, Err(err)) => bail!("guest rejected the expected plan: {err:#}"),
        (refused, Ok(_)) => bail!("guest accepted a case outside its scope ({refused:?})"),
        (refused, Err(err)) => ensure!(
            error_chain_contains(&err, refused.refusal()),
            "guest refused {refused:?} case for another reason: {err:#}"
        ),
    }
    Ok(scope)
}

fn check_corpus(cases: &[Value]) -> Result<BTreeMap<ProverScope, usize>> {
    let mut kzg = Kzg::default();
    let mut scopes = BTreeMap::new();
    for case in cases {
        let name = text(case, "name")?;
        let scope =
            check_case(case, &case["expected"], &mut kzg).with_context(|| name.to_owned())?;
        *scopes.entry(scope).or_default() += 1;
    }
    Ok(scopes)
}

fn assert_scopes(actual: &BTreeMap<ProverScope, usize>, expected: &[(ProverScope, usize)]) {
    let expected: BTreeMap<_, _> = expected.iter().copied().collect();
    assert_eq!(*actual, expected, "prover scope counts changed");
}

// Inbox-shape and Unzen refusals counted from boundary_cases.json at the pinned revision.
const BOUNDARY_SCOPES: [(ProverScope, usize); 5] = [
    (ProverScope::Accepted, 124),
    (ProverScope::NoBlocks, 1),
    (ProverScope::PreUnzen, 4),
    (ProverScope::FinalSourceForced, 17),
    (ProverScope::NonFinalNormalSource, 5),
];

#[test]
#[ignore = "needs TAIKO_DERIVATION_VECTORS_DIR"]
fn boundary_vectors_match_guest_proposal_path() -> Result<()> {
    let scopes = check_corpus(&corpus(BOUNDARY_FILE, BOUNDARY_CASES)?)?;
    assert_scopes(&scopes, &BOUNDARY_SCOPES);
    Ok(())
}

#[test]
#[ignore = "needs TAIKO_DERIVATION_VECTORS_DIR"]
fn model_vectors_match_guest_proposal_path() -> Result<()> {
    let model = corpus(MODEL_FILE, MODEL_CASES)?;
    let names: HashSet<&str> = model
        .iter()
        .filter_map(|case| case["name"].as_str())
        .collect();
    for case in corpus(BOUNDARY_FILE, BOUNDARY_CASES)? {
        ensure!(
            names.contains(text(&case, "name")?),
            "model corpus lacks a boundary input"
        );
    }
    let scopes = check_corpus(&model)?;
    // generate_model_inputs.py adds 63 sequences: 36 Inbox-shaped (single source or forced
    // prefix) and 27 with several normal sources.
    let mut expected = BOUNDARY_SCOPES;
    for (scope, count) in &mut expected {
        *count += match scope {
            ProverScope::Accepted => 36,
            ProverScope::NonFinalNormalSource => 27,
            _ => 0,
        };
    }
    assert_scopes(&scopes, &expected);
    Ok(())
}

fn find_case<'a>(cases: &'a [Value], name: &str) -> Result<&'a Value> {
    cases
        .iter()
        .find(|case| case["name"] == name)
        .with_context(|| format!("missing case {name}"))
}

fn mutate(expected: &Value, pointer: &str) -> Result<Value> {
    let mut mutated = expected.clone();
    let field = mutated
        .pointer_mut(pointer)
        .with_context(|| format!("no field {pointer}"))?;
    *field = match field {
        Value::Number(n) => json!(n.as_u64().context("u64 field")? + 1),
        Value::Bool(b) => json!(!*b),
        // Flip the last hex digit so the value stays well-formed.
        Value::String(s) => {
            let mut digits = s.clone();
            let last = digits.pop().context("empty string field")?;
            digits.push(if last == '0' { '1' } else { '0' });
            json!(digits)
        }
        _ => bail!("unsupported mutation {pointer}"),
    };
    Ok(mutated)
}

fn reverse_candidates(expected: &Value, pointer: &str) -> Result<Value> {
    let mut mutated = expected.clone();
    let field = mutated
        .pointer_mut(pointer)
        .with_context(|| format!("no field {pointer}"))?;
    let encoded = hex::decode(field.as_str().context("transactions hex")?)?;
    let mut transactions: Vec<TransactionSigned> = alloy_rlp::decode_exact(&encoded)?;
    ensure!(
        transactions.len() >= 2 && transactions.first() != transactions.last(),
        "need two distinct candidates"
    );
    transactions.reverse();
    let mut out = Vec::new();
    alloy_rlp::encode_list(&transactions, &mut out);
    *field = json!(hex::encode(out));
    Ok(mutated)
}

/// Every compared field and every plan field the guest reads must be able to fail a case.
#[test]
#[ignore = "needs TAIKO_DERIVATION_VECTORS_DIR"]
fn mutated_expectations_are_rejected() -> Result<()> {
    let cases = corpus(BOUNDARY_FILE, BOUNDARY_CASES)?;
    let mut kzg = Kzg::default();
    let control = find_case(&cases, "valid_control")?;
    let ordered = find_case(&cases, "ordered_candidates")?;
    for case in [control, ordered] {
        ensure!(check_case(case, &case["expected"], &mut kzg)? == ProverScope::Accepted);
    }

    let compared = [
        "/source_block_counts/0",
        "/extracted_manifests_rlp_hex/0",
        "/blocks/0/number",
        "/blocks/0/timestamp",
        "/blocks/0/coinbase",
        "/blocks/0/anchor_block_number",
        "/blocks/0/gas_limit",
        "/blocks/0/is_forced_inclusion",
        "/headers/0/gas_limit",
        "/headers/0/extra_data_hex",
        "/headers/0/anchor_block_number",
        "/headers/0/anchor_first",
        "/next_parent/number",
        "/next_parent/timestamp",
        "/next_parent/gas_limit",
        "/next_parent/anchor_block_number",
    ];
    for pointer in compared {
        let mutated = mutate(&control["expected"], pointer)?;
        ensure!(
            check_case(control, &mutated, &mut kzg).is_err(),
            "accepted mutation {pointer}"
        );
    }
    for pointer in [
        "/blocks/0/transactions_rlp_hex",
        "/headers/0/transactions_rlp_hex",
    ] {
        let mutated = reverse_candidates(&ordered["expected"], pointer)?;
        ensure!(
            check_case(ordered, &mutated, &mut kzg).is_err(),
            "accepted candidate reorder at {pointer}"
        );
    }

    // The guest itself, not only the comparison, must reject plans that misstate these fields.
    let guest_read = [
        (control, mutate(&control["expected"], "/blocks/0/number")?),
        (
            control,
            mutate(&control["expected"], "/blocks/0/timestamp")?,
        ),
        (control, mutate(&control["expected"], "/blocks/0/coinbase")?),
        (
            control,
            mutate(&control["expected"], "/headers/0/gas_limit")?,
        ),
        (
            control,
            mutate(&control["expected"], "/headers/0/extra_data_hex")?,
        ),
        (
            control,
            mutate(&control["expected"], "/headers/0/anchor_block_number")?,
        ),
        (
            ordered,
            mutate(&ordered["expected"], "/headers/0/anchor_first")?,
        ),
        (
            ordered,
            reverse_candidates(&ordered["expected"], "/headers/0/transactions_rlp_hex")?,
        ),
    ];
    for (case, mutated) in guest_read {
        let input = Case::parse(case)?;
        let chain = Chain::new(input.chain_id)?;
        let sources = input.sources(&mut kzg)?;
        ensure!(
            validate_plan(&input, &chain, &sources, &mutated).is_err(),
            "guest accepted a misstated plan for {}",
            input.name
        );
    }
    Ok(())
}

#[test]
#[ignore = "needs TAIKO_DERIVATION_FUZZ_CORPUS"]
fn seeded_vectors_match_guest_proposal_path() -> Result<()> {
    let path = std::env::var_os("TAIKO_DERIVATION_FUZZ_CORPUS")
        .context("set TAIKO_DERIVATION_FUZZ_CORPUS to the emitted expected.json")?;
    let cases = read_corpus(path.into(), None)?;
    let scopes = check_corpus(&cases)?;
    assert_scopes(&scopes, &[(ProverScope::Accepted, cases.len())]);
    Ok(())
}
