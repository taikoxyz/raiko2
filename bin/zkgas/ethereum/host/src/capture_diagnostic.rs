//! Opt-in capture stages and categories, never a provider log transcript.
use std::{
    fmt,
    sync::{Arc, Mutex, OnceLock},
};

use alloy_transport::{TransportError, TransportErrorKind};
use anyhow::{Error, Result, ensure};
use serde_json::{Value, json};
use tracing::{
    Event, Instrument, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{Layer, layer::Context, prelude::*, registry::LookupSpan};

const PROVIDER: &str = "raiko2_provider::on_the_spot_witness";
const TRIE: &str = "raiko2_provider::on_the_spot_witness::trie";
const HOST: &str = "ethereum_workload_host::capture_diagnostic";
const SPAN: &str = "ethereum_capture_diagnostic";
const STAGES: [&str; 11] = [
    "fetch",
    "access_list",
    "execute",
    "pre_state_proofs",
    "post_state_proofs",
    "complete",
    "removed_account_proof",
    "new_account_proof",
    "changed_storage_proof",
    "storage_preimages",
    "final_storage_proof",
];
pub(crate) const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;

#[derive(Clone, Default)]
struct State {
    last: Option<usize>,
    counts: [u64; 11],
    saturated: bool,
    error: Option<Value>,
}

#[derive(Clone, Default)]
pub(crate) struct Recorder(Arc<Mutex<State>>);

fn stage(target: &str, message: &str) -> Option<usize> {
    match (target, message) {
        (PROVIDER, "Fetching block data") => Some(0),
        (PROVIDER, "Preprocessing transactions with access lists") => Some(1),
        (PROVIDER, "Executing block on dedicated thread") => Some(2),
        (PROVIDER, "Building pre-state proofs") => Some(3),
        (PROVIDER, "Building post-state proofs") => Some(4),
        (PROVIDER, "Preflight check completed successfully") => Some(5),
        (TRIE, "Hydrating proof for destroyed account") => Some(6),
        (TRIE, "Hydrating proof for new account") => Some(7),
        (TRIE, "Hydrating proof for new or removed slots") => Some(8),
        (TRIE, "Using debug_storageRangeAt to find preimages for orphan nodes") => Some(9),
        (TRIE, "Fetching final proofs for missing storage keys") => Some(10),
        _ => None,
    }
}

#[derive(Default)]
struct Message(String);
impl fmt::Write for Message {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.0.len() + s.len() > 128 {
            return Err(fmt::Error);
        }
        self.0.push_str(s);
        Ok(())
    }
}
impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" && value.len() <= 128 {
            self.0.push_str(value);
        }
    }
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        use fmt::Write;
        if field.name() == "message" && write!(self, "{value:?}").is_err() {
            self.0.clear();
        }
    }
}

impl Recorder {
    fn event(&self, event: &Event<'_>) {
        let target = event.metadata().target();
        if target != PROVIDER && target != TRIE {
            return;
        }
        let mut message = Message::default();
        event.record(&mut message);
        let Some(stage) = stage(target, &message.0) else {
            return;
        };
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.last = Some(stage);
        if let Some(next) = state.counts[stage].checked_add(1) {
            state.counts[stage] = next;
        } else {
            state.saturated = true;
        }
    }

    pub(crate) fn record_error(&self, error: &Error) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // Preserve the original witness error rather than its later sanitized wrapper.
        if state.error.is_none() {
            state.error = Some(classify(error));
        }
    }

    pub(crate) fn snapshot(&self, block_number: u64, block_hash: &str, success: bool) -> Value {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let counts: serde_json::Map<String, Value> = STAGES
            .iter()
            .zip(state.counts)
            .map(|(name, count)| ((*name).to_owned(), json!(count)))
            .collect();
        json!({"schema_version":1,"scope":"ethereum_witness_capture",
            "block_number":block_number,"block_hash":block_hash,
            "status":if success {"complete"} else {"failed"},
            "last_observed_stage":state.last.map(|i|STAGES[i]),
            "stage_counts":counts,"counters_saturated":state.saturated,"error":state.error,
            "stage_scope":"fixed events inside this capture span; not a failing-RPC inference"})
    }
}

/// A span owns its original recorder identity even if its worker outlives capture.
#[derive(Clone)]
struct CaptureSpan(Recorder);

fn mark_capture<S: Subscriber + for<'a> LookupSpan<'a>>(
    recorder: &Recorder,
    attrs: &tracing::span::Attributes<'_>,
    id: &tracing::span::Id,
    ctx: &Context<'_, S>,
) {
    if attrs.metadata().target() == HOST && attrs.metadata().name() == SPAN {
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(CaptureSpan(recorder.clone()));
        }
    }
}

fn in_capture<S: Subscriber + for<'a> LookupSpan<'a>>(
    recorder: &Recorder,
    ctx: &Context<'_, S>,
) -> bool {
    ctx.lookup_current().is_some_and(|span| {
        span.scope().any(|parent| {
            parent
                .extensions()
                .get::<CaptureSpan>()
                .is_some_and(|marker| Arc::ptr_eq(&marker.0.0, &recorder.0))
        })
    })
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Recorder {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: Context<'_, S>,
    ) {
        mark_capture(self, attrs, id, &ctx);
    }
    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        if in_capture(self, &ctx) {
            self.event(event);
        }
    }
}

#[derive(Clone)]
struct ActiveLayer(Arc<Mutex<Option<Recorder>>>);
impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for ActiveLayer {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: Context<'_, S>,
    ) {
        let recorder = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(recorder) = recorder {
            mark_capture(&recorder, attrs, id, &ctx);
        }
    }
    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let recorder = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(recorder) = recorder {
            if in_capture(&recorder, &ctx) {
                recorder.event(event);
            }
        }
    }
}

/// One active opt-in capture at a time; ordinary captures install no subscriber.
pub(crate) struct Session {
    pub(crate) recorder: Recorder,
    active: Arc<Mutex<Option<Recorder>>>,
}
impl Session {
    pub(crate) fn start() -> Result<Self> {
        static ACTIVE: OnceLock<Arc<Mutex<Option<Recorder>>>> = OnceLock::new();
        static INSTALLED: OnceLock<Result<(), ()>> = OnceLock::new();
        let active = ACTIVE.get_or_init(Default::default).clone();
        let installed = INSTALLED.get_or_init(|| {
            tracing::subscriber::set_global_default(
                tracing_subscriber::registry().with(ActiveLayer(active.clone())),
            )
            .map_err(|_| ())
        });
        ensure!(
            installed.is_ok(),
            "capture diagnostic subscriber unavailable"
        );
        let mut slot = active.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(slot.is_none(), "another capture diagnostic is active");
        let recorder = Recorder::default();
        *slot = Some(recorder.clone());
        drop(slot);
        Ok(Self { recorder, active })
    }

    pub(crate) fn observe<F: std::future::Future>(
        &self,
        future: F,
    ) -> impl std::future::Future<Output = F::Output> {
        future.instrument(tracing::debug_span!(target: HOST, "ethereum_capture_diagnostic"))
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let mut slot = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.0, &self.recorder.0))
        {
            *slot = None;
        }
    }
}

fn transport_detail(rpc: &TransportError) -> Value {
    if let Some(response) = rpc.as_error_resp() {
        return json!({"category":"rpc","jsonrpc_code":response.code,"context_hint":null});
    }
    if let TransportError::Transport(kind) = rpc {
        if let Some(http) = kind.as_http_error() {
            return json!({"category":"http","http_status":http.status,"context_hint":null});
        }
        if matches!(kind, TransportErrorKind::Custom(reason) if reason.to_string()=="RPC response byte limit exceeded")
        {
            return json!({"category":"response_size_limit","context_hint":null});
        }
    }
    json!({"category":"transport","context_hint":null})
}

fn nested_transport(
    mut error: &(dyn std::error::Error + 'static),
    method: Option<&'static str>,
) -> Option<Value> {
    // The block/EVM wrappers omit source(); callers unwrap those explicitly.
    // Bound the remaining ordinary source chain, including unknown external errors.
    for _ in 0..8 {
        if let Some(rpc) = error.downcast_ref::<TransportError>() {
            let mut value = transport_detail(rpc);
            value["method"] = json!(method);
            return Some(value);
        }
        error = error.source()?;
    }
    None
}

fn provider_method(text: &str) -> Option<&'static str> {
    // This is the immediate private ProviderDb error's fixed Display contract,
    // not a scan of arbitrary provider messages or the transport error payload.
    [
        "eth_getProof",
        "eth_getCode",
        "eth_getStorageAt",
        "eth_getBlockByHash",
        "eth_getBlockByNumber",
        "eth_getBalance",
        "eth_getTransactionCount",
    ]
    .into_iter()
    .find(|method| text == format!("{method} failed"))
}

fn transaction_detail(error: &reth_revm::context_interface::result::InvalidTransaction) -> Value {
    use reth_revm::context_interface::result::InvalidTransaction as Tx;
    match error {
        Tx::NonceTooHigh { tx, state } => {
            json!({"variant":"nonce_too_high","tx_nonce":tx,"state_nonce":state})
        }
        Tx::NonceTooLow { tx, state } => {
            json!({"variant":"nonce_too_low","tx_nonce":tx,"state_nonce":state})
        }
        Tx::TxGasLimitGreaterThanCap { gas_limit, cap } => {
            json!({"variant":"gas_limit_cap","gas_limit":gas_limit,"cap":cap})
        }
        Tx::CallGasCostMoreThanGasLimit {
            initial_gas,
            gas_limit,
        } => json!({"variant":"initial_gas","initial_gas":initial_gas,"gas_limit":gas_limit}),
        Tx::GasFloorMoreThanGasLimit {
            gas_floor,
            gas_limit,
        } => json!({"variant":"gas_floor","gas_floor":gas_floor,"gas_limit":gas_limit}),
        Tx::LackOfFundForMaxFee { .. } => json!({"variant":"insufficient_funds"}),
        Tx::InvalidChainId => json!({"variant":"invalid_chain_id"}),
        Tx::MissingChainId => json!({"variant":"missing_chain_id"}),
        Tx::CallerGasLimitMoreThanBlock => json!({"variant":"gas_limit_exceeds_block"}),
        Tx::GasPriceLessThanBasefee => json!({"variant":"gas_price_below_base_fee"}),
        Tx::PriorityFeeGreaterThanMaxFee => json!({"variant":"priority_fee_exceeds_max"}),
        Tx::RejectCallerWithCode => json!({"variant":"caller_has_code"}),
        _ => json!({"variant":"other"}),
    }
}

fn evm_detail(error: &(dyn std::error::Error + 'static)) -> Value {
    use raiko2_provider::on_the_spot_witness::db::DbError;
    use reth_revm::{
        context_interface::result::{EVMError, InvalidHeader, InvalidTransaction},
        database_interface::bal::EvmDatabaseError,
    };
    type CaptureEvmError = EVMError<EvmDatabaseError<DbError>, InvalidTransaction>;
    let Some(error) = error.downcast_ref::<CaptureEvmError>() else {
        return json!({"evm_kind":"unknown","rpc":nested_transport(error,None)});
    };
    match error {
        EVMError::Transaction(error) => {
            json!({"evm_kind":"transaction","transaction":transaction_detail(error)})
        }
        EVMError::Header(error) => json!({"evm_kind":"header","variant":match error {
            InvalidHeader::PrevrandaoNotSet => "missing_prevrandao",
            InvalidHeader::ExcessBlobGasNotSet => "missing_excess_blob_gas",
        }}),
        EVMError::Database(error) => {
            let (kind, rpc) = match error {
                EvmDatabaseError::Bal(_) => ("block_access_list", None),
                EvmDatabaseError::Database(DbError::Provider(error)) => {
                    let method = provider_method(&error.to_string());
                    ("provider", nested_transport(error, method))
                }
                EvmDatabaseError::Database(DbError::Other(error)) => {
                    ("other", nested_transport(error.as_ref(), None))
                }
            };
            json!({"evm_kind":"database","database_kind":kind,"rpc":rpc})
        }
        EVMError::Custom(_) | EVMError::CustomAny(_) => json!({"evm_kind":"custom"}),
    }
}

fn block_detail(error: &reth_evm::block::BlockExecutionError) -> Value {
    use reth_evm::execute::{
        BlockExecutionError as Block, BlockValidationError as Validation,
        InternalBlockExecutionError as Internal,
    };
    match error {
        Block::Internal(Internal::EVM { hash, error }) => json!({
            "kind":"internal","variant":"evm","transaction_hash":hash,
            "cause":evm_detail(error.as_ref()),
        }),
        Block::Internal(Internal::Other(error)) => json!({
            "kind":"internal","variant":"other","rpc":nested_transport(error.as_ref(),None),
        }),
        Block::Validation(error) => {
            let mut detail = match error {
                Validation::InvalidTx { hash, error } => json!({
                    "variant":"invalid_transaction","transaction_hash":hash,
                    "transaction":error.as_invalid_tx_err().map(transaction_detail),
                }),
                Validation::EVM { hash, error } => json!({
                    "variant":"evm","transaction_hash":hash,"cause":evm_detail(error.as_ref()),
                }),
                Validation::TransactionGasLimitMoreThanAvailableBlockGas {
                    transaction_gas_limit,
                    block_available_gas,
                } => json!({
                    "variant":"transaction_gas_limit","transaction_gas_limit":transaction_gas_limit,
                    "block_available_gas":block_available_gas,
                }),
                Validation::IncrementBalanceFailed => json!({"variant":"increment_balance"}),
                Validation::MissingParentBeaconBlockRoot => {
                    json!({"variant":"missing_parent_beacon_root"})
                }
                Validation::CancunGenesisParentBeaconBlockRootNotZero { .. } => {
                    json!({"variant":"nonzero_genesis_beacon_root"})
                }
                Validation::BeaconRootContractCall { .. } => {
                    json!({"variant":"beacon_root_contract_call"})
                }
                Validation::BlockHashContractCall { .. } => {
                    json!({"variant":"block_hash_contract_call"})
                }
                Validation::WithdrawalRequestsContractCall { .. } => {
                    json!({"variant":"withdrawal_requests_contract_call"})
                }
                Validation::ConsolidationRequestsContractCall { .. } => {
                    json!({"variant":"consolidation_requests_contract_call"})
                }
                Validation::BuilderDepositRequestsContractCall { .. } => {
                    json!({"variant":"builder_deposit_requests_contract_call"})
                }
                Validation::BuilderExitRequestsContractCall { .. } => {
                    json!({"variant":"builder_exit_requests_contract_call"})
                }
                Validation::DepositRequestDecode(_) => json!({"variant":"deposit_request_decode"}),
                Validation::BlockGasExceeded => json!({"variant":"block_gas_exceeded"}),
                Validation::Other(error) => {
                    json!({"variant":"other","rpc":nested_transport(error.as_ref(),None)})
                }
            };
            detail["kind"] = json!("validation");
            detail
        }
    }
}

fn classify(error: &Error) -> Value {
    for cause in error.chain() {
        if let Some(rpc) = cause.downcast_ref::<TransportError>() {
            return transport_detail(rpc);
        }
        if let Some(join) = cause.downcast_ref::<tokio::task::JoinError>() {
            return json!({"category":"execution_worker","cancelled":join.is_cancelled(),"panicked":join.is_panic(),"context_hint":null});
        }
        if cause
            .downcast_ref::<tokio::time::error::Elapsed>()
            .is_some()
        {
            return json!({"category":"timeout","context_hint":null});
        }
    }
    let block = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<reth_evm::block::BlockExecutionError>());
    let category = if block.is_some() {
        "block_execution"
    } else {
        "unclassified"
    };
    let hints = [
        ("accountProof invalid", "aggregate_account_proof"),
        ("storage root mismatch", "storage_root_mismatch"),
        ("invalid account proof", "account_proof"),
        ("inconsistent account proof", "account_proof_consistency"),
        ("invalid proof response", "proof_response"),
        ("missing storage trie for account", "missing_storage_trie"),
        (
            "preflight db capture missing after execution",
            "missing_execution_database",
        ),
        (
            "Preimage storage key is missing from debug response",
            "missing_storage_preimage",
        ),
        ("failed to find ancestors", "ancestor_proof"),
    ];
    // Only static context labels leave this function. Provider text/URLs never do.
    let context = error.chain().find_map(|cause| {
        let text = cause.to_string();
        hints
            .iter()
            .find_map(|(needle, label)| text.contains(needle).then_some(*label))
    });
    let mut report = json!({"category":category,"context_hint":context});
    if let Some(block) = block {
        report["block_detail"] = block_detail(block);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    fn scoped(f: impl FnOnce()) {
        tracing::debug_span!(target:HOST,"ethereum_capture_diagnostic").in_scope(f);
    }

    #[test]
    fn provider_stage_is_retained_without_arbitrary_event_fields() {
        let recorder = Recorder::default();
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(recorder.clone()),
            || {
                scoped(|| {
                    tracing::debug!(target:PROVIDER, endpoint="credential-sentinel", "Executing block on dedicated thread");
                })
            },
        );
        let snapshot = recorder.snapshot(1, "0x00", false);
        assert_eq!(snapshot["last_observed_stage"], "execute");
        assert!(!snapshot.to_string().contains("credential-sentinel"));
    }

    #[test]
    fn unscoped_unrelated_and_nonallowlisted_messages_are_ignored() {
        let recorder = Recorder::default();
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(recorder.clone()),
            || {
                tracing::debug!(target:PROVIDER,"Fetching block data");
                scoped(|| {
                    tracing::debug!(target:"unrelated","Fetching block data");
                    tracing::debug!(target:PROVIDER,"credential-sentinel {}", "Fetching block data");
                    tracing::debug!(target:PROVIDER,"{}", "x".repeat(4096));
                });
            },
        );
        assert!(recorder.snapshot(1, "0x00", false)["last_observed_stage"].is_null());
    }

    #[test]
    fn typed_rpc_error_is_recognized_without_rendered_method_or_service_message() {
        let payload:alloy_json_rpc::ErrorPayload=serde_json::from_value(json!({"code":-32602,"message":"credential-sentinel storage root mismatch","data":"endpoint-sentinel"})).unwrap();
        let error = Error::new(TransportError::err_resp(payload)).context("opaque wrapper");
        let report = classify(&error);
        assert_eq!(report["category"], "rpc");
        assert_eq!(report["jsonrpc_code"], -32602);
        assert!(report["context_hint"].is_null());
        assert!(!report.to_string().contains("sentinel"));
    }

    #[test]
    fn local_proof_context_is_retained_without_an_rpc_method() {
        assert_eq!(
            classify(&anyhow!("storage root mismatch"))["context_hint"],
            "storage_root_mismatch"
        );
    }

    #[test]
    fn unknown_error_never_becomes_an_inferred_transport_failure() {
        let report = classify(&anyhow!("https://endpoint-sentinel credential-sentinel"));
        assert_eq!(report["category"], "unclassified");
        assert!(!report.to_string().contains("sentinel"));
    }

    #[test]
    fn block_gas_validation_exposes_only_its_variant_and_numbers() {
        let error = Error::new(reth_evm::block::BlockExecutionError::Validation(
            reth_evm::execute::BlockValidationError::TransactionGasLimitMoreThanAvailableBlockGas {
                transaction_gas_limit: 101,
                block_available_gas: 100,
            },
        ));
        let report = classify(&error);
        assert_eq!(report["block_detail"]["kind"], "validation");
        assert_eq!(report["block_detail"]["variant"], "transaction_gas_limit");
        assert_eq!(report["block_detail"]["transaction_gas_limit"], 101);
        assert_eq!(report["block_detail"]["block_available_gas"], 100);
    }

    #[test]
    fn boxed_evm_database_error_retains_the_static_rpc_method_and_code() {
        use raiko2_provider::on_the_spot_witness::db::DbError;
        use reth_revm::{
            context_interface::result::{EVMError, InvalidTransaction},
            database_interface::bal::EvmDatabaseError,
        };
        let payload: alloy_json_rpc::ErrorPayload = serde_json::from_value(json!({
            "code": -32602, "message": "service detail omitted", "data": "response detail omitted"
        }))
        .unwrap();
        let database = DbError::Other(Error::new(TransportError::err_resp(payload)));
        let evm: EVMError<EvmDatabaseError<DbError>, InvalidTransaction> =
            EVMError::Database(EvmDatabaseError::Database(database));
        let error = Error::new(reth_evm::block::BlockExecutionError::Internal(
            reth_evm::execute::InternalBlockExecutionError::EVM {
                hash: alloy_primitives::B256::ZERO,
                error: Box::new(evm),
            },
        ));
        assert!(
            !error
                .chain()
                .any(|cause| cause.downcast_ref::<TransportError>().is_some())
        );
        let report = classify(&error);
        let detail = &report["block_detail"];
        assert_eq!(detail["kind"], "internal");
        assert_eq!(detail["cause"]["evm_kind"], "database");
        assert_eq!(detail["cause"]["rpc"]["jsonrpc_code"], -32602);
        assert!(!report.to_string().contains("detail omitted"));
    }

    #[test]
    fn system_call_error_retains_its_variant_without_its_message() {
        let error = Error::new(reth_evm::block::BlockExecutionError::Validation(
            reth_evm::execute::BlockValidationError::BlockHashContractCall {
                message: "service detail omitted".into(),
            },
        ));
        let report = classify(&error);
        assert_eq!(
            report["block_detail"]["variant"],
            "block_hash_contract_call"
        );
        assert!(!report.to_string().contains("detail omitted"));
    }

    #[test]
    fn original_failure_is_not_replaced_by_the_sanitized_wrapper() {
        let recorder = Recorder::default();
        recorder.record_error(&anyhow!("storage root mismatch"));
        recorder.record_error(&anyhow!("Ethereum execution witness acquisition failed"));
        assert_eq!(
            recorder.snapshot(1, "0x00", false)["error"]["context_hint"],
            "storage_root_mismatch"
        );
        assert!(
            serde_json::to_vec(&recorder.snapshot(u64::MAX, &"0".repeat(66), false))
                .unwrap()
                .len()
                < MAX_DIAGNOSTIC_BYTES
        );
    }

    #[test]
    fn global_worker_child() {
        if std::env::var_os("ETH_CAPTURE_DIAGNOSTIC_CHILD").is_none() {
            return;
        }
        let session = Session::start().unwrap();
        assert!(Session::start().is_err());
        let span = tracing::debug_span!(target:HOST,"ethereum_capture_diagnostic");
        std::thread::spawn(move || {
            span.in_scope(|| tracing::debug!(target:PROVIDER,"Building pre-state proofs"))
        })
        .join()
        .unwrap();
        assert_eq!(
            session.recorder.snapshot(1, "0x00", false)["last_observed_stage"],
            "pre_state_proofs"
        );
        // Exercise an event emitted by the actual cached provider crate, not only
        // a host fake. The in-process transport returns no block; no socket/RPC
        // endpoint, witness execution or VM is involved.
        let service = tower::service_fn(
            |request: alloy_json_rpc::RequestPacket| -> alloy_transport::TransportFut<'static> {
                Box::pin(async move {
                    let request = serde_json::to_value(request).unwrap();
                    Ok(serde_json::from_value(
                        json!({"jsonrpc":"2.0","id":request["id"],"result":null}),
                    )
                    .unwrap())
                })
            },
        );
        let provider = alloy_provider::ProviderBuilder::new()
            .connect_client(alloy_rpc_client::RpcClient::builder().transport(service, false));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(session.observe(
            raiko2_provider::on_the_spot_witness::execution_witness(
                reth_evm_ethereum::EthEvmConfig::mainnet(),
                &provider,
                alloy_eips::BlockNumberOrTag::Number(1),
            ),
        ));
        assert!(result.is_err());
        assert_eq!(
            session.recorder.snapshot(1, "0x00", false)["stage_counts"]["fetch"],
            1
        );
        let old_span = tracing::debug_span!(target: HOST, "ethereum_capture_diagnostic");
        drop(session);
        let next = Session::start().unwrap();
        old_span
            .in_scope(|| tracing::debug!(target: PROVIDER, "Executing block on dedicated thread"));
        assert!(
            next.recorder.snapshot(1, "0x00", false)["last_observed_stage"].is_null(),
            "old worker span must not write into the next capture"
        );
    }

    #[test]
    fn global_subscriber_reaches_a_dedicated_worker_and_resets_between_captures() {
        let exe = std::env::current_exe().unwrap();
        let name = format!(
            "{}::global_worker_child",
            module_path!().split_once("::").unwrap().1
        );
        let child = std::process::Command::new(exe)
            .args(["--exact", &name, "--test-threads=1"])
            .env("ETH_CAPTURE_DIAGNOSTIC_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    }
}
