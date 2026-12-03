//! Time canonical replay of one witnessed Ethereum execution payload.
use std::{
    fmt::Debug,
    path::PathBuf,
    time::{Duration, Instant},
};

use alethia_reth_evm::zk_gas::unzen_guard::{
    EthereumUnzenObserver, UnzenGuardError, UnzenGuardInput, UnzenGuardProfile,
};
use alloy_evm::{
    Evm, ToTxEnv,
    block::{BlockExecutor, TxResult},
};
use anyhow::{Result, ensure};
use clap::{Parser, ValueEnum};
use ethereum_workload_core::{EthereumBlockExecutor, validate_ethereum_block_with_executor};
use reth_ethereum_primitives::{Block, Receipt};
use reth_evm::{
    ConfigureEvm,
    block::BlockExecutionError,
    execute::{BlockExecutionOutput, Executor},
};
use reth_evm_ethereum::EthEvmConfig;
use reth_primitives_traits::RecoveredBlock;
use reth_revm::{
    Database,
    db::{State, states::bundle_state::BundleRetention},
};
use serde_json::{Value, json};

use crate::report::{InputArgs, envelope, public_hex, publish};

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum Collector {
    Disabled,
    ReservesOnly,
}

#[derive(Parser)]
#[command(about = "Validate and optionally quote one witnessed Ethereum Mainnet block")]
pub struct NativeArgs {
    #[command(flatten)]
    input: InputArgs,
    #[arg(long, value_enum, default_value = "reserves-only")]
    collector: Collector,
    #[arg(long)]
    output: PathBuf,
}

type Observation = Result<UnzenGuardInput, UnzenGuardError>;

struct TimedExecutor {
    collector: Collector,
    elapsed: Duration,
    observation: Option<Observation>,
}

impl EthereumBlockExecutor for TimedExecutor {
    fn execute<DB: Database + Debug>(
        &mut self,
        config: &EthEvmConfig,
        block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<BlockExecutionOutput<Receipt>, BlockExecutionError> {
        let start = Instant::now();
        let output = match self.collector {
            Collector::Disabled => config.executor(db).execute(block)?,
            Collector::ReservesOnly => {
                // Match BasicBlockExecutor's bundled state and revert retention. The shared
                // validator admits only payloads preceding Ethereum's block-access-list fork.
                let mut state = State::builder()
                    .with_database(db)
                    .with_bundle_update()
                    .build();
                let env = config
                    .evm_env(block.header())
                    .map_err(BlockExecutionError::other)?;
                let ctx = config
                    .context_for_block(block)
                    .map_err(BlockExecutionError::other)?;
                let evm = config.evm_with_env_and_inspector(
                    &mut state,
                    env,
                    EthereumUnzenObserver::default(),
                );
                let mut executor = config.create_executor(evm, ctx);
                executor.apply_pre_execution_changes()?;
                for recovered in block.transactions_recovered() {
                    let env = recovered.to_tx_env();
                    let prepared = EthereumUnzenObserver::prepare(&env, executor.evm().ctx());
                    executor.evm_mut().inspector_mut().start(prepared);
                    let output = executor.execute_transaction_without_commit((env, recovered))?;
                    executor
                        .evm_mut()
                        .inspector_mut()
                        .finish(&output.result().state);
                    executor.commit_transaction(output);
                    executor.evm_mut().inspector_mut().commit();
                }
                let (evm, result) = executor.finish()?;
                self.observation = Some(evm.inspector().report());
                drop(evm);
                state.merge_transitions(BundleRetention::Reverts);
                BlockExecutionOutput {
                    result,
                    state: state.take_bundle(),
                }
            }
        };
        self.elapsed = start.elapsed();
        Ok(output)
    }
}

fn profiles(observation: Option<Observation>) -> (Vec<Value>, bool) {
    let Some(observation) = observation else {
        return (vec![], true);
    };
    let mut complete = true;
    let profiles = [("linear-key", UnzenGuardProfile::LinearKey), ("pair-aware", UnzenGuardProfile::PairAware)]
        .map(|(name, profile)| match observation.and_then(|input| profile.quote_block(input)) {
            Ok(quote) => json!({"profile":name, "blocks":[quote], "sum_of_block_pgu_equivalent":quote.total_pgu_equivalent.to_string()}),
            Err(error) => {
                complete = false;
                json!({"profile":name, "blocks":[null], "sum_of_block_pgu_equivalent":null, "errors_by_block_index":{"0":error.to_string()}})
            }
        });
    (Vec::from(profiles), complete)
}

pub fn run(args: NativeArgs) -> Result<()> {
    zkgas::validate_new_file_destination(&args.output)?;
    let (bytes, input) = args.input.load()?;
    let length = bytes.len();
    drop(bytes);
    let mut executor = TimedExecutor {
        collector: args.collector,
        elapsed: Duration::ZERO,
        observation: None,
    };
    let start = Instant::now();
    let result = validate_ethereum_block_with_executor(
        input,
        args.input.expected_block_hash,
        &mut executor,
    )?;
    let elapsed = start.elapsed();
    let observation = executor.observation;
    let (profiles, complete) = profiles(observation);
    let observed = observation.and_then(Result::ok);
    let error = observation.and_then(Result::err);
    let mut report = envelope("ethereum-block-native", &args.input.input_sha256, length)?;
    report["observations"] = json!({
        "collector":args.collector.to_possible_value().unwrap().get_name(),
        "native_elapsed_ns":elapsed.as_nanos(), "execution_elapsed_ns":executor.elapsed.as_nanos(),
        "result":result, "public_values":public_hex(&result)?,
        "blocks":[{"block_index":0, "block_number":result.block_number, "raw_unzen":observed.map(|v|v.raw_unzen),
            "reserves":observed.map(|v|v.reserves), "reserves_error":error.map(|v|v.to_string())}]
    });
    report["profiles"] = json!(profiles);
    publish(&args.output, &report)?;
    ensure!(
        complete,
        "observer or quote unavailable; see diagnostic report"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alethia_reth_evm::zk_gas::unzen_guard::UnzenGuardReserves;

    #[test]
    fn observer_failure_and_profile_overflow_remain_unavailable() {
        let (rows, complete) = profiles(Some(Err(UnzenGuardError::ArithmeticOverflow)));
        assert!(!complete);
        assert!(rows.iter().all(|row| row["blocks"][0].is_null()
            && row["sum_of_block_pgu_equivalent"].is_null()
            && row["errors_by_block_index"]["0"].is_string()));
        let input = UnzenGuardInput {
            raw_unzen: 0,
            reserves: UnzenGuardReserves {
                raw_access_list_storage_keys: u64::MAX,
                ..Default::default()
            },
        };
        let (rows, complete) = profiles(Some(Ok(input)));
        assert!(!complete);
        assert!(rows[0]["sum_of_block_pgu_equivalent"].is_null());
        assert_eq!(rows[1]["sum_of_block_pgu_equivalent"], "0");
    }
}
