//! File-only repricing of committed node observations with frozen Unzen guard tariffs.

use std::{
    collections::BTreeSet,
    fs::OpenOptions,
    io::{BufRead, BufReader, Read},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

use alethia_reth_evm::zk_gas::pricing::{
    UnzenGuardBreakdown, UnzenGuardInput, UnzenGuardProfile, UnzenGuardReserves,
};
use anyhow::{Context, Result, bail, ensure};
use raiko2_zkgas_trace::{BlockWorkloadQuote, ExecutionProfile};
use rustix::fs::OFlags;
use serde::Serialize;

use crate::{
    compare::{validate_node_pricing, validate_node_proposal_sums, validate_quote_topology},
    contracts::{CompleteQuoteV1, MAX_INPUT_ROWS, QuoteKey, QuoteRowV1, decimal_u128},
    identity::{canonical_json, sha256_hex},
    output::{AtomicFileWriter, CommitOutcome},
};

const FULL_MODEL_ID: &str = "80160649d7d29a85879cd9524b35c271a4b8638f64de94eef91d016e56121cf8";
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_RECORD_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BLOCKS: usize = 100_000;

/// Explicit selection of a frozen experimental tariff profile.
#[derive(Clone, Copy, Debug, clap::ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuardProfile {
    /// Include both raw access-list key and construction-pair reserves.
    LinearKey,
    /// Include construction pairs with a zero raw-key tariff.
    PairAware,
}

impl From<GuardProfile> for UnzenGuardProfile {
    fn from(profile: GuardProfile) -> Self {
        match profile {
            GuardProfile::LinearKey => Self::LinearKey,
            GuardProfile::PairAware => Self::PairAware,
        }
    }
}

/// File-only counterfactual replay options; a profile is always explicit.
#[derive(Debug, clap::Parser)]
#[command(
    about = "Reprice retained committed node quotes with an explicit experimental Unzen guard profile"
)]
pub struct UnzenGuardArgs {
    /// QuoteRowV1 JSONL from the frozen full-model Shadow collector.
    #[arg(long)]
    pub quotes: PathBuf,
    /// Immutable destination for the repriced JSONL.
    #[arg(long)]
    pub output: PathBuf,
    /// Frozen tariff profile to apply to every block.
    #[arg(long, value_enum)]
    pub profile: GuardProfile,
}

#[derive(Serialize)]
struct GuardStages<T> {
    calibrated_unzen: T,
    ecmul: T,
    access_list_linear: T,
    access_list_pairs: T,
    container: T,
}

impl GuardStages<u64> {
    fn from_breakdown(quote: UnzenGuardBreakdown) -> Self {
        // The Reth evaluator has already checked the sum of all nonnegative terms.
        let calibrated_unzen = quote.converted_unzen_pgu_equivalent;
        let ecmul = calibrated_unzen + quote.ecmul_pgu_equivalent;
        let access_list_linear = ecmul + quote.access_list_linear_pgu_equivalent;
        let access_list_pairs = access_list_linear + quote.access_list_pairs_pgu_equivalent;
        Self {
            calibrated_unzen,
            ecmul,
            access_list_linear,
            access_list_pairs,
            container: quote.total_pgu_equivalent,
        }
    }
}

#[derive(Serialize)]
struct RepricedBlock {
    block_index: usize,
    block_number: u64,
    #[serde(with = "decimal_u128")]
    full_model_node_pgu: u128,
    breakdown: UnzenGuardBreakdown,
    stages: GuardStages<u64>,
}

#[derive(Serialize)]
struct RepricedRow<'a> {
    schema_version: u32,
    key: &'a QuoteKey,
    public_output: &'a str,
    proposal_id: u64,
    source_quote_sha256: String,
    canonical_quote_sha256: String,
    source_model_id: &'a str,
    source_execution_profile: ExecutionProfile,
    profile: GuardProfile,
    collection_mode: &'static str,
    scope: &'static str,
    unit: &'static str,
    blocks: Vec<RepricedBlock>,
    sum_of_block_stages: GuardStages<String>,
    #[serde(with = "decimal_u128")]
    raw_unzen_sum: u128,
    #[serde(with = "decimal_u128")]
    full_model_sum_of_block_node_pgu: u128,
    #[serde(with = "decimal_u128")]
    full_model_aggregate_ceil_node_pgu: u128,
}

fn block_input(block: &BlockWorkloadQuote) -> Result<UnzenGuardInput> {
    let node = &block.node;
    let semantic = node
        .semantic_counters
        .context("missing node semantic counters")?;
    ensure!(
        semantic.diagnostic.is_none(),
        "node semantic counter diagnostic: {:?}",
        semantic.diagnostic
    );
    let ecmul = semantic
        .ecmul
        .context("missing successful ECMUL observations")?;
    let raw_access_list_storage_keys = semantic
        .access_list_raw_storage_keys
        .context("missing raw access-list storage-key observations")?;
    ensure!(
        ecmul.successful_calls.checked_mul(6_000) == Some(ecmul.successful_native_gas),
        "successful ECMUL native gas/count mismatch"
    );
    ensure!(
        u128::from(ecmul.successful_scalar_work_units) <= u128::from(ecmul.successful_calls) * 507,
        "successful ECMUL scalar work/count mismatch"
    );
    ensure!(
        ecmul.failed_calls != 0 || ecmul.failed_native_gas == 0,
        "failed ECMUL native gas without a call"
    );
    let pricing = &node.pricing;
    Ok(UnzenGuardInput {
        raw_unzen: node.unzen_zkgas,
        reserves: UnzenGuardReserves {
            successful_ecmul_work_units: ecmul.successful_scalar_work_units,
            effective_access_list_items: pricing.access_list_items,
            raw_access_list_storage_keys,
            access_list_same_low32_pairs: pricing.access_list_construction_pairs,
            access_list_other_key_pairs: pricing.access_list_construction_other_pairs,
            access_list_address_pairs: pricing.access_list_address_pairs,
            storage_journal_work_units: pricing.storage_journal_work_units,
            account_journal_work_units: pricing.account_journal_work_units,
            account_cache_work_units: pricing.account_cache_work_units,
            storage_transition_work_units: pricing.storage_transition_work_units,
        },
    })
}

fn reprice<'a>(
    source: &'a CompleteQuoteV1,
    record: &[u8],
    profile: GuardProfile,
) -> Result<RepricedRow<'a>> {
    let quote = &source.quote;
    ensure!(
        source.calibration_profile == FULL_MODEL_ID && quote.model_id == FULL_MODEL_ID,
        "unsupported source full-model identity"
    );
    ensure!(
        source.prediction_surface == "prove" && source.prediction_unit == "sp1_pgu",
        "unsupported source prediction surface or unit"
    );
    ensure!(
        source.execution_profile == quote.execution_profile,
        "source execution profile mismatch"
    );
    validate_quote_topology(source)?;
    ensure!(
        source
            .proposal
            .fork_segments
            .iter()
            .all(|segment| segment.fork == "UNZEN"),
        "quote must cover only UNZEN blocks"
    );
    validate_node_proposal_sums(quote)?;

    let evaluator = UnzenGuardProfile::from(profile);
    let mut blocks = Vec::with_capacity(quote.blocks.len());
    for block in &quote.blocks {
        let result = (|| -> Result<_> {
            let pricing = &block.node.pricing;
            validate_node_pricing(pricing, true)?;
            let breakdown = evaluator.quote_block(block_input(block)?)?;
            Ok(RepricedBlock {
                block_index: block.block_index,
                block_number: block.block_number,
                full_model_node_pgu: pricing.known_subtotal_pgu,
                breakdown,
                stages: GuardStages::from_breakdown(breakdown),
            })
        })();
        blocks.push(result.with_context(|| format!("block {}", block.block_number))?);
    }

    let sum = |field: fn(&GuardStages<u64>) -> u64| {
        // MAX_BLOCKS bounds the number of u64 terms, and their sum fits in u128.
        blocks
            .iter()
            .map(|block| u128::from(field(&block.stages)))
            .sum::<u128>()
            .to_string()
    };
    let sum_of_block_stages = GuardStages {
        calibrated_unzen: sum(|stages| stages.calibrated_unzen),
        ecmul: sum(|stages| stages.ecmul),
        access_list_linear: sum(|stages| stages.access_list_linear),
        access_list_pairs: sum(|stages| stages.access_list_pairs),
        container: sum(|stages| stages.container),
    };
    let input_object: serde_json::Value = serde_json::from_slice(record)?;
    Ok(RepricedRow {
        schema_version: 1,
        key: &source.key,
        public_output: &source.proposal.public_output,
        proposal_id: source.proposal.proposal_id,
        source_quote_sha256: sha256_hex(record),
        canonical_quote_sha256: sha256_hex(&canonical_json(&input_object)?),
        source_model_id: &quote.model_id,
        source_execution_profile: source.execution_profile,
        profile,
        collection_mode: "reused_full_shadow",
        scope: "node_committed",
        unit: "sp1_pgu_equivalent",
        blocks,
        sum_of_block_stages,
        raw_unzen_sum: quote.node.unzen_zkgas_sum,
        full_model_sum_of_block_node_pgu: quote.node.sum_of_block_known_pgu,
        full_model_aggregate_ceil_node_pgu: quote.node.block_local_known_pgu,
    })
}

/// Stream complete quote rows and publish the resulting JSONL atomically.
///
/// # Errors
/// Fails if any record is invalid, selectors or arithmetic are unavailable, a resource bound is
/// exceeded, or publication fails. An existing destination is reused only if its bytes match.
pub fn run_unzen_guard(args: &UnzenGuardArgs) -> Result<CommitOutcome> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(&args.quotes)
        .with_context(|| format!("open {}", args.quotes.display()))?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "quote input must be a regular file");
    let expected_bytes = metadata.len();
    ensure!(
        expected_bytes <= MAX_FILE_BYTES,
        "quote file byte limit exceeded"
    );

    let mut reader = BufReader::new(file.take(expected_bytes + 1));
    let mut output = AtomicFileWriter::new(&args.output, MAX_FILE_BYTES)?;
    let mut buffer = Vec::new();
    let mut keys = BTreeSet::new();
    let mut bytes_read = 0u64;
    let mut block_count = 0usize;
    loop {
        buffer.clear();
        let count = reader
            .by_ref()
            .take(MAX_RECORD_BYTES + 1)
            .read_until(b'\n', &mut buffer)?;
        if count == 0 {
            break;
        }
        let line = keys.len() + 1;
        (|| {
            ensure!(line <= MAX_INPUT_ROWS, "quote row count limit exceeded");
            ensure!(
                count as u64 <= MAX_RECORD_BYTES,
                "quote record byte limit exceeded"
            );
            bytes_read += count as u64;
            ensure!(
                bytes_read <= expected_bytes,
                "quote file length changed during read"
            );
            let record = buffer
                .strip_suffix(b"\n")
                .map_or(buffer.as_slice(), |body| {
                    body.strip_suffix(b"\r").unwrap_or(body)
                });
            let quote = match serde_json::from_slice::<QuoteRowV1>(record)? {
                QuoteRowV1::Complete(quote) => quote,
                QuoteRowV1::Failed(failed) => bail!(
                    "source quote for sample {:?} failed ({})",
                    failed.sample_id,
                    failed.failure.code
                ),
            };
            ensure!(keys.insert(quote.key.clone()), "duplicate quote key");
            block_count = block_count
                .checked_add(quote.quote.blocks.len())
                .context("quote block count overflow")?;
            ensure!(
                block_count <= MAX_BLOCKS,
                "quote block count limit exceeded"
            );

            let row = reprice(&quote, record, args.profile)?;
            let mut encoded = serde_json::to_vec(&row)?;
            encoded.push(b'\n');
            output.append(&encoded)
        })()
        .with_context(|| format!("quote line {line}"))?;
    }
    ensure!(
        bytes_read == expected_bytes,
        "quote file length changed during read"
    );
    ensure!(!keys.is_empty(), "quote file contains no rows");
    output.commit()
}
