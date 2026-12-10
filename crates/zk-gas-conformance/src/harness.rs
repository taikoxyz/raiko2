//! Runs one harness vector through alethia-reth's production `TaikoEvmFactory`.
//!
//! The factory installs the Unzen zk gas schedule and, on 32-bit targets, the wide-length charging
//! adapter, so the same code measures a 64-bit host and the riscv32 RISC Zero guest.

use std::collections::BTreeMap;

use alethia_reth_evm::{
    factory::TaikoEvmFactory,
    spec::TaikoSpecId,
    zk_gas::{adapter::ZK_GAS_LIMIT_ERR, unzen::BLOCK_ZK_GAS_LIMIT},
};
use alloy_evm::{Evm, EvmEnv, EvmFactory};
use alloy_primitives::{Address, Bytes, U64, U256};
use reth_revm::{
    context::{
        BlockEnv, CfgEnv, TxEnv,
        result::{EVMError, ExecutionResult},
    },
    db::InMemoryDB,
    inspector::NoOpInspector,
    primitives::TxKind,
    state::{AccountInfo, Bytecode},
};
use serde::{Deserialize, Serialize};

/// Chain id of the harness environment (taiko-mono `testdata/zk_gas_vectors/README.md`).
const HARNESS_CHAIN_ID: u64 = 167_001;

/// Intrinsic gas of a call with empty calldata; the top frame starts with exactly `frame_gas`.
const EMPTY_CALL_INTRINSIC_GAS: u64 = 21_000;

/// The plain (no-inspector) EVM the production factory builds over an in-memory pre-state.
type FactoryEvm = <TaikoEvmFactory as EvmFactory>::Evm<InMemoryDB, NoOpInspector>;

/// The input of a harness vector: one tx from `caller` to `to` with empty calldata, value 0,
/// gas price 0 and base fee 0.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessInput {
    /// Pre-state accounts.
    pub alloc: BTreeMap<Address, AllocAccount>,
    /// Tx sender; its nonce comes from `alloc` (0 when absent).
    pub caller: Address,
    /// Called account.
    pub to: Address,
    /// Gas available to the top frame.
    pub frame_gas: U64,
    /// Block zk gas limit of the schedule.
    pub zk_block_limit: U64,
    /// Block number.
    pub number: U256,
    /// Block timestamp.
    pub timestamp: U256,
    /// Block beneficiary.
    pub coinbase: Address,
}

/// Pre-state of one account. Only `balance` is required.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocAccount {
    /// Balance in wei.
    pub balance: U256,
    /// Account nonce.
    #[serde(default)]
    pub nonce: U64,
    /// Runtime bytecode; empty for an account without code.
    #[serde(default)]
    pub code: Bytes,
    /// Storage slot to value.
    #[serde(default)]
    pub storage: BTreeMap<U256, U256>,
}

/// How a harness frame ended, spelled as in a vector's `expected.status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStatus {
    /// The tx succeeded.
    Success,
    /// The tx reverted.
    Revert,
    /// The tx halted exceptionally.
    Halt,
    /// A charge exceeded the block zk gas limit and the tx aborted.
    ZkLimit,
}

/// The production result of one harness run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameResult {
    /// The frame's zk gas, excluding the tx intrinsic charge; `None` for [`FrameStatus::ZkLimit`].
    pub frame_zk_gas: Option<u64>,
    /// How the frame ended.
    pub status: FrameStatus,
}

/// One charge the production meter reported, in execution order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Charge {
    /// An interpreter step.
    Step {
        /// Call depth (a tx's top frame is 1).
        depth: u64,
        /// Program counter.
        pc: u64,
        /// Opcode.
        op: u8,
        /// The frame's remaining gas before the step.
        gas: u64,
        /// The frame's remaining gas after the step, as fed to the meter.
        gas_after: u64,
        /// Whether the step opened a frame and was charged its spawn estimate.
        spawn: bool,
        /// The zk gas charged, or the amount the meter refused.
        zk: u64,
        /// Whether the meter accepted the charge.
        ok: bool,
    },
    /// A precompile run.
    Precompile {
        /// The call's code address.
        address: Address,
        /// Gas supplied to the precompile.
        supplied: u64,
        /// Gas it had left.
        left: u64,
        /// Whether it returned without halting.
        success: bool,
        /// The zk gas charged, or the amount the meter refused.
        zk: u64,
        /// Whether the meter accepted the charge.
        ok: bool,
    },
}

/// One vector handed to the width guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestCase {
    /// Corpus vector id.
    pub id: String,
    /// The vector's input.
    pub input: HarnessInput,
}

/// The production run of one vector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseRun {
    /// Corpus vector id.
    pub id: String,
    /// The frame result, equal on the untraced and the traced run.
    pub frame: FrameResult,
    /// The traced run's charges.
    pub charges: Vec<Charge>,
}

/// What [`run_cases`] returns and the width guest commits to its journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestOutput {
    /// `usize::BITS` of the target that ran the vectors: 32 in the riscv32 guest.
    pub pointer_width: u32,
    /// One run per input case, in input order.
    pub runs: Vec<CaseRun>,
}

/// Runs `input` once through the production factory and returns its frame result.
///
/// # Errors
///
/// Fails when the vector needs a schedule other than Unzen's or the tx fails validation.
pub fn run_case(input: &HarnessInput) -> Result<FrameResult, String> {
    let mut evm = factory_evm(input)?;
    transact(&mut evm, input)
}

/// Runs `input` with the production meter's trace sink installed and returns the frame result
/// with every step and precompile charge.
///
/// # Errors
///
/// Fails as [`run_case`] does, and when the meter reports an event a harness run cannot have.
#[cfg(feature = "trace")]
pub fn run_case_traced(input: &HarnessInput) -> Result<(FrameResult, Vec<Charge>), String> {
    let log = alethia_reth_evm::zk_gas::trace::TraceLog::default();
    let mut evm = factory_evm(input)?;
    evm.meter_mut()
        .ok_or("the Unzen factory EVM installed no zk gas meter")?
        .set_trace_sink(Some(Box::new(log.clone())));
    let frame = transact(&mut evm, input)?;
    Ok((frame, charges(&log.take())?))
}

/// Runs every case untraced and traced and requires both runs to agree.
///
/// # Errors
///
/// Fails on the first case [`run_case`] or [`run_case_traced`] rejects, and when tracing changes
/// a frame result.
#[cfg(feature = "trace")]
pub fn run_cases(cases: &[GuestCase]) -> Result<GuestOutput, String> {
    let mut runs = Vec::with_capacity(cases.len());
    for case in cases {
        let error = |err: String| format!("{}: {err}", case.id);
        let plain = run_case(&case.input).map_err(error)?;
        let (traced, charges) = run_case_traced(&case.input).map_err(error)?;
        if plain != traced {
            return Err(format!(
                "{}: trace side effect: untraced {plain:?}, traced {traced:?}",
                case.id
            ));
        }
        runs.push(CaseRun {
            id: case.id.clone(),
            frame: plain,
            charges,
        });
    }
    Ok(GuestOutput {
        pointer_width: usize::BITS,
        runs,
    })
}

/// Builds the factory EVM over the vector's pre-state.
fn factory_evm(input: &HarnessInput) -> Result<FactoryEvm, String> {
    let limit: u64 = input.zk_block_limit.to();
    if limit != BLOCK_ZK_GAS_LIMIT {
        return Err(format!(
            "zk_block_limit {limit} differs from the Unzen limit {BLOCK_ZK_GAS_LIMIT} that the \
             production factory meters with"
        ));
    }
    Ok(TaikoEvmFactory.create_evm(harness_db(&input.alloc)?, harness_env(input)))
}

/// Executes the harness tx and reads the frame's zk gas from the production meter.
fn transact(evm: &mut FactoryEvm, input: &HarnessInput) -> Result<FrameResult, String> {
    let status = match evm.transact(harness_tx(input)?) {
        Ok(result) => match result.result {
            ExecutionResult::Success { .. } => FrameStatus::Success,
            ExecutionResult::Revert { .. } => FrameStatus::Revert,
            ExecutionResult::Halt { .. } => FrameStatus::Halt,
        },
        Err(EVMError::Custom(message)) if message == ZK_GAS_LIMIT_ERR => {
            return Ok(FrameResult {
                frame_zk_gas: None,
                status: FrameStatus::ZkLimit,
            });
        }
        Err(err) => return Err(format!("harness tx failed: {err}")),
    };
    let meter = evm
        .meter()
        .ok_or("the Unzen factory EVM installed no zk gas meter")?;
    Ok(FrameResult {
        frame_zk_gas: Some(meter.tx_zk_gas_used()),
        status,
    })
}

/// Unzen environment with the tx gas cap and the block gas limit raised to `u64::MAX` and a zero
/// base fee.
fn harness_env(input: &HarnessInput) -> EvmEnv<TaikoSpecId> {
    let mut cfg_env = CfgEnv::new()
        .with_chain_id(HARNESS_CHAIN_ID)
        .with_spec_and_mainnet_gas_params(TaikoSpecId::UNZEN);
    cfg_env.tx_gas_limit_cap = Some(u64::MAX);
    let block_env = BlockEnv {
        number: input.number,
        beneficiary: input.coinbase,
        timestamp: input.timestamp,
        gas_limit: u64::MAX,
        basefee: 0,
        ..Default::default()
    };
    EvmEnv::new(cfg_env, block_env)
}

/// In-memory pre-state holding every `alloc` account.
fn harness_db(alloc: &BTreeMap<Address, AllocAccount>) -> Result<InMemoryDB, String> {
    let mut db = InMemoryDB::default();
    for (address, account) in alloc {
        let mut info = AccountInfo {
            balance: account.balance,
            nonce: account.nonce.to(),
            ..Default::default()
        };
        if !account.code.is_empty() {
            let bytecode = Bytecode::new_raw_checked(account.code.clone())
                .map_err(|err| format!("invalid code at {address}: {err:?}"))?;
            info.code_hash = bytecode.hash_slow();
            info.code = Some(bytecode);
        }
        db.insert_account_info(*address, info);
        for (slot, value) in &account.storage {
            db.insert_account_storage(*address, *slot, *value)
                .map_err(|err| format!("storage insert at {address}: {err:?}"))?;
        }
    }
    Ok(db)
}

/// The harness tx: `caller` calls `to` with empty calldata, value 0 and gas price 0.
fn harness_tx(input: &HarnessInput) -> Result<TxEnv, String> {
    let frame_gas: u64 = input.frame_gas.to();
    let gas_limit = frame_gas
        .checked_add(EMPTY_CALL_INTRINSIC_GAS)
        .ok_or_else(|| format!("frame_gas {frame_gas} leaves no room for the intrinsic gas"))?;
    let nonce = input
        .alloc
        .get(&input.caller)
        .map_or(0, |account| account.nonce.to());
    TxEnv::builder()
        .caller(input.caller)
        .kind(TxKind::Call(input.to))
        .chain_id(Some(HARNESS_CHAIN_ID))
        .nonce(nonce)
        .gas_limit(gas_limit)
        .gas_price(0)
        .value(U256::ZERO)
        .data(Bytes::new())
        .build()
        .map_err(|err| format!("harness tx env: {err:?}"))
}

/// Maps a harness run's trace records to its charges: a leading reset, then only step and
/// precompile charges (a harness run has no intrinsic charge and no commit).
#[cfg(feature = "trace")]
fn charges(
    records: &[alethia_reth_evm::zk_gas::trace::TraceRecord],
) -> Result<Vec<Charge>, String> {
    use alethia_reth_evm::zk_gas::trace::{TraceRecord, ZkGasTraceEvent};

    let mut events = records.iter().filter_map(|record| match record {
        TraceRecord::Event(event) => Some(event),
        TraceRecord::Pre(_) => None,
    });
    match events.next() {
        Some(ZkGasTraceEvent::TxReset) => {}
        other => {
            return Err(format!(
                "a harness run starts with a zk gas reset, got {other:?}"
            ));
        }
    }
    events
        .map(|event| match *event {
            ZkGasTraceEvent::Step {
                depth,
                pc,
                opcode,
                gas_before,
                gas_after,
                spawned,
                zk_charge,
                ok,
            } => Ok(Charge::Step {
                depth: depth as u64,
                pc: pc as u64,
                op: opcode,
                gas: gas_before,
                gas_after,
                spawn: spawned,
                zk: zk_charge,
                ok,
            }),
            ZkGasTraceEvent::Precompile {
                address,
                supplied,
                left,
                success,
                zk_charge,
                ok,
            } => Ok(Charge::Precompile {
                address,
                supplied,
                left,
                success,
                zk: zk_charge,
                ok,
            }),
            ref other => Err(format!(
                "unexpected zk gas event in a harness run: {other:?}"
            )),
        })
        .collect()
}
