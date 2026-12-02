//! Native reserve observations for a canonically reconstructed Shasta proposal.
mod profile;

pub use profile::{ExecutionProfile, ExecutionProfileError, apply_execution_profile};

use alethia_reth_block::{
    config::TaikoEvmConfig,
    derived_block::{
        DerivedBlockExecutionOutcome, execute_derived_block_with_unzen_guard_and_meter,
    },
};
use alethia_reth_evm::zk_gas::unzen_guard::UnzenGuardMode;
pub use alethia_reth_evm::zk_gas::unzen_guard::{
    UnzenGuardBreakdown, UnzenGuardError, UnzenGuardInput, UnzenGuardProfile, UnzenGuardReserves,
};
use alloy_primitives::B256;
use anyhow::{Context, Result};
use raiko2_primitives_shasta::GuestInput;
use raiko2_stateless::reconstruct_block_from_transactions_with_executor_and_witness_resources;
use reth_ethereum_primitives::Block;
use reth_evm::block::BlockExecutionError;
use reth_primitives_traits::{RecoveredBlock, SealedHeader};
use reth_revm::Database;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Instant};

/// Select non-enforcing observation independently of the admission policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuardCollectionMode {
    Disabled,
    ReservesOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GuardBlockObservation {
    pub block_index: usize,
    pub block_number: u64,
    /// Finalized Unzen score for the committed transactions.
    pub raw_unzen: u64,
    pub reserves: Option<UnzenGuardReserves>,
    pub attempted_reserves: Option<UnzenGuardReserves>,
    pub attempted_transaction_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reserves_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempted_reserves_error: Option<String>,
}

/// Profile totals sum block ceilings. A null entry or total means unavailable.
#[derive(Clone, Debug, Serialize)]
pub struct GuardProfileQuote {
    pub profile: &'static str,
    pub blocks: Vec<Option<UnzenGuardBreakdown>>,
    /// Decimal string, preserving the u128 range for JSON consumers.
    pub sum_of_block_pgu_equivalent: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub errors_by_block_index: BTreeMap<usize, String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GuardProposalObservation {
    pub collector: GuardCollectionMode,
    pub execution_profile: ExecutionProfile,
    pub public_output: B256,
    pub native_elapsed_ns: u128,
    pub blocks: Vec<GuardBlockObservation>,
    pub profiles: Vec<GuardProfileQuote>,
}

fn receipt(
    mode: GuardCollectionMode,
    result: Option<Result<UnzenGuardReserves, UnzenGuardError>>,
) -> (Option<UnzenGuardReserves>, Option<String>) {
    match result {
        Some(Ok(value)) => (Some(value), None),
        Some(Err(error)) => (None, Some(error.to_string())),
        None if mode == GuardCollectionMode::ReservesOnly => {
            (None, Some("missing reserve receipt".into()))
        }
        None => (None, None),
    }
}

fn quote_blocks(
    blocks: &[GuardBlockObservation],
    name: &'static str,
    profile: UnzenGuardProfile,
) -> GuardProfileQuote {
    let mut quotes = Vec::with_capacity(blocks.len());
    let mut errors = BTreeMap::new();
    let mut sum = Some(0u128);
    for block in blocks {
        let quote = block
            .reserves
            .ok_or_else(|| {
                block
                    .reserves_error
                    .clone()
                    .unwrap_or_else(|| "missing committed reserves".into())
            })
            .and_then(|reserves| {
                profile
                    .quote_block(UnzenGuardInput {
                        raw_unzen: block.raw_unzen,
                        reserves,
                    })
                    .map_err(|e| e.to_string())
            });
        match quote {
            Ok(value) => {
                // At most usize::MAX block totals, each bounded by u64::MAX.
                sum = sum.and_then(|n| n.checked_add(u128::from(value.total_pgu_equivalent)));
                quotes.push(Some(value));
            }
            Err(error) => {
                errors.insert(block.block_index, error);
                sum = None;
                quotes.push(None);
            }
        }
    }
    GuardProfileQuote {
        profile: name,
        blocks: quotes,
        sum_of_block_pgu_equivalent: sum.map(|n| n.to_string()),
        errors_by_block_index: errors,
    }
}

struct GuardExecutor {
    collector: GuardCollectionMode,
    profile: ExecutionProfile,
    index: usize,
    observation: Option<GuardBlockObservation>,
}

impl raiko2_stateless::DerivedBlockExecutor for GuardExecutor {
    fn execute<DB: Database + std::fmt::Debug>(
        &mut self,
        evm_config: &TaikoEvmConfig,
        parent_header: &SealedHeader,
        derived_block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<DerivedBlockExecutionOutcome, BlockExecutionError> {
        let mode = match self.collector {
            GuardCollectionMode::Disabled => UnzenGuardMode::Disabled,
            GuardCollectionMode::ReservesOnly => UnzenGuardMode::Shadow,
        };
        let outcome = execute_derived_block_with_unzen_guard_and_meter(
            evm_config,
            parent_header,
            derived_block,
            db,
            mode,
            |meter| {
                apply_execution_profile(meter, self.profile).map_err(BlockExecutionError::other)
            },
        )?;
        let (reserves, reserves_error) = receipt(self.collector, outcome.unzen_guard_reserves);
        let (attempted_reserves, attempted_reserves_error) =
            receipt(self.collector, outcome.attempted_unzen_guard_reserves);
        self.observation = Some(GuardBlockObservation {
            block_index: self.index,
            block_number: derived_block.header().number,
            raw_unzen: outcome.finalized_block_zk_gas,
            reserves,
            reserves_error,
            attempted_reserves,
            attempted_reserves_error,
            attempted_transaction_count: outcome.attempted_transaction_count,
        });
        Ok(outcome)
    }
}

/// Validate ordinary GuestInput and collect receipts from the same execution.
/// Failed measurements leave the affected receipt/quote unavailable without invalidating the proposal.
pub fn collect_proposal_guard_receipts(
    input: &GuestInput,
    collector: GuardCollectionMode,
    execution_profile: ExecutionProfile,
) -> Result<GuardProposalObservation> {
    let start = Instant::now();
    let mut blocks = Vec::with_capacity(input.witnesses.len());
    let public_output =
        raiko2_guest_common::prove_shasta_proposal_with_reconstructor(input, |request| {
            let mut executor = GuardExecutor {
                collector,
                profile: execution_profile,
                index: request.index,
                observation: None,
            };
            let outcome = reconstruct_block_from_transactions_with_executor_and_witness_resources(
                request.anchor_tx,
                request.transactions,
                request.block_env,
                request.witness,
                request.ancestor_headers,
                request.shared_state_nodes,
                request.chain_spec,
                request.evm_config,
                &mut executor,
            )?;
            blocks.push(
                executor
                    .observation
                    .context("missing derived block execution")?,
            );
            Ok(outcome)
        })?;
    let native_elapsed_ns = start.elapsed().as_nanos();
    let profiles = match collector {
        GuardCollectionMode::Disabled => Vec::new(),
        GuardCollectionMode::ReservesOnly => vec![
            quote_blocks(&blocks, "linear-key", UnzenGuardProfile::LinearKey),
            quote_blocks(&blocks, "pair-aware", UnzenGuardProfile::PairAware),
        ],
    };
    Ok(GuardProposalObservation {
        collector,
        execution_profile,
        public_output,
        native_elapsed_ns,
        blocks,
        profiles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_receipt_keeps_rejected_nonce_attempt_separate_from_committed_reserves() {
        let decoder = flate2::read::GzDecoder::new(
            &include_bytes!("../tests/fixtures/repeated-access-list-key.json.gz")[..],
        );
        let input: GuestInput = serde_json::from_reader(decoder).unwrap();
        let canonical_output = raiko2_guest_common::prove_shasta_proposal(&input).unwrap();
        let output =
            raiko2_guest_common::prove_shasta_proposal_with_reconstructor(&input, |mut request| {
                assert_eq!(request.transactions.len(), 1);
                // Replay the already-committed signed user transaction. The duplicate's nonce
                // is now too low, but its access list was observed at the EVM boundary.
                let duplicate = request.transactions[0].clone();
                request.transactions.push(duplicate);
                let mut executor = GuardExecutor {
                    collector: GuardCollectionMode::ReservesOnly,
                    profile: ExecutionProfile::LegacyUnzen,
                    index: request.index,
                    observation: None,
                };
                let outcome =
                    reconstruct_block_from_transactions_with_executor_and_witness_resources(
                        request.anchor_tx,
                        request.transactions,
                        request.block_env,
                        request.witness,
                        request.ancestor_headers,
                        request.shared_state_nodes,
                        request.chain_spec,
                        request.evm_config,
                        &mut executor,
                    )?;
                let block = executor.observation.unwrap();
                let committed = block.reserves.unwrap();
                let attempted = block.attempted_reserves.unwrap();
                assert_eq!(committed.raw_access_list_storage_keys, 4);
                assert_eq!(committed.access_list_same_low32_pairs, 6);
                assert_eq!(attempted.raw_access_list_storage_keys, 8);
                assert_eq!(attempted.access_list_same_low32_pairs, 12);
                assert_eq!(block.attempted_transaction_count, Some(3));
                Ok(outcome)
            })
            .unwrap();
        assert_eq!(output, canonical_output);
    }

    #[test]
    fn unavailable_receipts_and_overflow_keep_other_quotes() {
        let collected = GuardCollectionMode::ReservesOnly;
        for result in [None, Some(Err(UnzenGuardError::InvalidInput("ledger")))] {
            let (reserves, error) = receipt(collected, result);
            assert!(reserves.is_none());
            assert!(error.is_some());
        }
        assert_eq!(receipt(GuardCollectionMode::Disabled, None), (None, None));
        let block = |index, reserves, error| GuardBlockObservation {
            block_index: index,
            block_number: index as u64,
            raw_unzen: 1,
            reserves,
            reserves_error: error,
            attempted_reserves: None,
            attempted_reserves_error: Some("attempted ledger unavailable".into()),
            attempted_transaction_count: None,
        };
        let overflow = UnzenGuardReserves {
            raw_access_list_storage_keys: u64::MAX,
            ..Default::default()
        };
        let blocks = [
            block(0, None, Some("committed ledger unavailable".into())),
            block(1, Some(overflow), None),
            block(2, Some(Default::default()), None),
        ];
        let linear = quote_blocks(&blocks, "linear-key", UnzenGuardProfile::LinearKey);
        assert_eq!(
            linear.errors_by_block_index[&0],
            "committed ledger unavailable"
        );
        assert_eq!(
            linear.errors_by_block_index[&1],
            UnzenGuardError::ArithmeticOverflow.to_string()
        );
        assert!(linear.blocks[0].is_none() && linear.blocks[1].is_none());
        assert_eq!(linear.blocks[2].unwrap().total_pgu_equivalent, 4);
        assert!(linear.sum_of_block_pgu_equivalent.is_none());
        let pair = quote_blocks(&blocks[1..], "pair-aware", UnzenGuardProfile::PairAware);
        assert!(pair.errors_by_block_index.is_empty());
        assert_eq!(pair.sum_of_block_pgu_equivalent.as_deref(), Some("8"));
    }
}
