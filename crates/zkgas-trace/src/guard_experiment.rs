//! Native, non-enforcing collection experiment for the frozen Unzen reserve profiles.
//!
//! All modes use the same plain execution, stateless reconstruction and proposal validation.
//! No resource inspector, witness/MPT completion pricing, guest program or prover is run here.

use alethia_reth_block::{
    config::{MissingBaseFee, TaikoEvmConfig, TaikoNextBlockEnvAttributes},
    derived_block::DerivedBlockExecutionOutcome,
    executor::TaikoBlockExecutor,
};
use alethia_reth_evm::zk_gas::pricing::{UnzenGuardReserves, ZkGasMode, ZkGasShadowStatus};
use alloy_primitives::B256;
use anyhow::{Context, Result, ensure};
use raiko2_primitives_shasta::GuestInput;
use reth_ethereum_primitives::Block;
use reth_evm::{ConfigureEvm as _, block::BlockExecutionError};
use reth_primitives_traits::{RecoveredBlock, SealedHeader};
use reth_revm::{Database, State, db::states::bundle_state::BundleRetention};
use reth_trie_common::{HashedPostState, KeccakKeyHasher};
use serde::{Deserialize, Serialize};
use std::{sync::atomic::Ordering, time::Instant};

/// Explicit experimental collector selection. It never changes transaction admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuardCollectionMode {
    /// Run the ordinary Unzen meter with no new pricing collector.
    Disabled,
    /// Collect all existing full-model selectors in the plain executor.
    FullShadow,
    /// Collect only semantic observations used by the reserve profiles.
    ReservesOnly,
}

impl GuardCollectionMode {
    /// Select the upstream non-enforcing collection mode.
    const fn reth_mode(self) -> ZkGasMode {
        match self {
            Self::Disabled => ZkGasMode::Disabled,
            Self::FullShadow => ZkGasMode::Shadow,
            Self::ReservesOnly => ZkGasMode::UnzenGuard,
        }
    }
}

/// One block's actual native collector receipts, never reconstructed from a price.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GuardBlockObservation {
    /// Zero-based position within this proposal.
    pub block_index: usize,
    /// Reconstructed L2 block number.
    pub block_number: u64,
    /// Committed Unzen total in its own score units.
    pub raw_unzen: u64,
    /// Committed full-model node subtotal, absent when this model was not collected or valid.
    pub full_model_node_pgu: Option<u128>,
    /// Committed candidate observations; absence in Disabled means unobserved, not zero.
    pub reserves: Option<UnzenGuardReserves>,
    /// Attempts include work later discarded; never fold these into the node committed quote.
    pub attempted_reserves: Option<UnzenGuardReserves>,
}

/// Same-input native collector experiment; elapsed time excludes file decoding and hashing.
#[derive(Clone, Debug, Serialize)]
pub struct GuardProposalObservation {
    /// Collector installed in every reconstructed block.
    pub collector: GuardCollectionMode,
    /// Explicit existing admission policy used for this replay.
    pub execution_profile: crate::ExecutionProfile,
    /// Public output returned by normal Shasta proposal validation.
    pub public_output: B256,
    /// Total sequential proposal-validation and reconstruction duration, in nanoseconds.
    pub native_elapsed_ns: u128,
    /// Ordered observations, one per reconstructed block.
    pub blocks: Vec<GuardBlockObservation>,
}

struct GuardExecutor {
    mode: GuardCollectionMode,
    profile: crate::ExecutionProfile,
    observed: Option<GuardBlockObservation>,
}

impl raiko2_stateless::DerivedBlockExecutor for GuardExecutor {
    fn execute<DB: Database + std::fmt::Debug>(
        &mut self,
        evm_config: &TaikoEvmConfig,
        parent_header: &SealedHeader,
        derived_block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<DerivedBlockExecutionOutcome, BlockExecutionError> {
        let mut state = State::builder()
            .with_database(db)
            .with_bundle_update()
            .build();
        let header = derived_block.header();
        let attributes = TaikoNextBlockEnvAttributes {
            timestamp: header.timestamp,
            suggested_fee_recipient: header.beneficiary,
            prev_randao: header.mix_hash,
            gas_limit: header.gas_limit,
            extra_data: header.extra_data.clone(),
            base_fee_per_gas: header.base_fee_per_gas.ok_or_else(|| {
                BlockExecutionError::other(MissingBaseFee {
                    block_number: header.number,
                })
            })?,
            parent_beacon_block_root: header.parent_beacon_block_root,
        };
        let environment = evm_config
            .next_evm_env(parent_header, &attributes)
            .map_err(BlockExecutionError::other)?;
        let mut evm = evm_config.evm_with_env(&mut state, environment);
        raiko2_stateless::workload_lab::apply_execution_profile(evm.meter_mut(), self.profile)
            .map_err(BlockExecutionError::other)?;
        let context = evm_config
            .context_for_next_block(parent_header, attributes)
            .map_err(BlockExecutionError::other)?;
        let finalized = context.finalized_block_zk_gas.clone();
        let executor = TaikoBlockExecutor::new_with_zk_gas_mode(
            evm,
            context,
            evm_config.executor_factory.spec().clone(),
            evm_config.executor_factory.receipt_builder(),
            self.mode.reth_mode(),
        );
        let execution = executor
            .execute_block_with_committed_transactions(derived_block.transactions_recovered())?;
        state.merge_transitions(BundleRetention::Reverts);
        let raw_unzen = finalized.load(Ordering::Relaxed);
        let reserves = execution
            .unzen_guard_reserves
            .transpose()
            .map_err(BlockExecutionError::other)?;
        let attempted_reserves = execution
            .attempted_unzen_guard_reserves
            .transpose()
            .map_err(BlockExecutionError::other)?;
        let full_model_node_pgu = execution.zk_gas_shadow_report.and_then(|report| {
            if let ZkGasShadowStatus::Incomplete { known, .. } = report.status() {
                Some(known.evm_local_known_subtotal_pgu())
            } else {
                None
            }
        });
        self.observed = Some(GuardBlockObservation {
            block_index: 0,
            block_number: header.number,
            raw_unzen,
            full_model_node_pgu,
            reserves,
            attempted_reserves,
        });
        let bundle = state.take_bundle();
        Ok(DerivedBlockExecutionOutcome {
            committed_transactions: execution.committed_transactions,
            execution_result: execution.execution_result,
            hashed_state: HashedPostState::from_bundle_state::<KeccakKeyHasher>(bundle.state()),
            finalized_block_zk_gas: raw_unzen,
            zk_gas_shadow_report: execution.zk_gas_shadow_report,
            attempted_zk_gas_shadow_report: execution.attempted_zk_gas_shadow_report,
            attempted_transaction_count: execution.attempted_transaction_count,
            unzen_guard_reserves: execution.unzen_guard_reserves,
            attempted_unzen_guard_reserves: execution.attempted_unzen_guard_reserves,
        })
    }
}

/// Run identical proposal validation under one explicit non-enforcing collector.
///
/// # Errors
/// Returns ordinary proposal validation errors, incomplete reserve receipts and arithmetic errors.
pub fn collect_proposal_guard_receipts(
    input: &GuestInput,
    collector: GuardCollectionMode,
    execution_profile: crate::ExecutionProfile,
) -> Result<GuardProposalObservation> {
    let start = Instant::now();
    let mut blocks = Vec::with_capacity(input.witnesses.len());
    let public_output = raiko2_guest_common::prove_shasta_proposal_with_reconstructor(
        input,
        |request| {
            let mut executor = GuardExecutor {
                mode: collector,
                profile: execution_profile,
                observed: None,
            };
            let outcome = raiko2_stateless::reconstruct_block_from_transactions_with_executor_and_witness_resources(
            request.anchor_tx, request.transactions, request.block_env, request.witness,
            request.ancestor_headers, request.shared_state_nodes, request.chain_spec,
            request.evm_config, &mut executor,
        )?;
            let mut observation = executor
                .observed
                .take()
                .context("missing guard collection observation")?;
            observation.block_index = request.index;
            ensure!(
                observation.reserves.is_some() == (collector != GuardCollectionMode::Disabled),
                "collector did not return its committed receipt"
            );
            ensure!(
                observation.attempted_reserves.is_some()
                    == (collector != GuardCollectionMode::Disabled),
                "collector did not return its attempted receipt"
            );
            blocks.push(observation);
            Ok(outcome)
        },
    )?;
    ensure!(
        !blocks.is_empty() && blocks.len() == input.witnesses.len(),
        "block topology mismatch"
    );
    Ok(GuardProposalObservation {
        collector,
        execution_profile,
        public_output,
        native_elapsed_ns: start.elapsed().as_nanos(),
        blocks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_modes_preserve_public_output_unzen_and_guard_receipts() {
        let input: GuestInput = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json"
        )).unwrap();
        let disabled = collect_proposal_guard_receipts(
            &input,
            GuardCollectionMode::Disabled,
            crate::ExecutionProfile::EvmGasOnly,
        )
        .unwrap();
        let full = collect_proposal_guard_receipts(
            &input,
            GuardCollectionMode::FullShadow,
            crate::ExecutionProfile::EvmGasOnly,
        )
        .unwrap();
        let guard = collect_proposal_guard_receipts(
            &input,
            GuardCollectionMode::ReservesOnly,
            crate::ExecutionProfile::EvmGasOnly,
        )
        .unwrap();
        assert_eq!(disabled.public_output, full.public_output);
        assert_eq!(full.public_output, guard.public_output);
        assert_eq!(disabled.blocks.len(), 192);
        for ((disabled, full), guard) in disabled.blocks.iter().zip(&full.blocks).zip(&guard.blocks)
        {
            assert_eq!(disabled.raw_unzen, full.raw_unzen);
            assert_eq!(full.raw_unzen, guard.raw_unzen);
            assert!(disabled.reserves.is_none());
            assert!(full.reserves.is_some());
            assert_eq!(full.reserves, guard.reserves);
            assert_eq!(full.attempted_reserves, guard.attempted_reserves);
        }
    }
}
