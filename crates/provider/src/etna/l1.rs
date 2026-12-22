//! Exact-hash L1 reads for Etna history and the existing MPT witness format.

use std::{collections::BTreeMap, time::Duration};

use alloy::{consensus::Header, eips::BlockId, rlp::encode};
use alloy_primitives::{Address, B256, Bytes, U64, U256};
use alloy_rpc_types_eth::EIP1186AccountProofResponse;
use alloy_sol_types::SolCall;
use etna_core::{
    fallback::{FALLBACK_KEYS_UPDATED, FallbackKeys, getFallbackKeysCall},
    l1_header::L1HeaderView,
};
use raiko2_primitives::{ExecutionWitness, RaikoError, RaikoResult, WitnessStateNode};
use raiko2_protocol_etna::l1_history::{
    HISTORY_ADDRESS, HISTORY_CODE_HASH, HISTORY_WINDOW, HistoryProof,
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{json, value::RawValue};
use url::Url;

use super::rpc::ReadRpc;

// Match the Etna client's window. Keep each historical read small even for older generations.
const FALLBACK_LOG_PAGE_BLOCKS: u64 = 10_000;

/// Direct raw headers, historical account/storage openings and fallback preimages.
#[async_trait::async_trait]
#[expect(
    clippy::double_must_use,
    reason = "async-trait adds must_use to already must-use boxed futures"
)]
pub trait EtnaL1Source: Send + Sync {
    async fn raw_header(&self, number: u64) -> RaikoResult<Vec<u8>>;

    /// Return `None` only for a confirmed history miss. Other errors must propagate.
    async fn raw_header_if_available(&self, number: u64) -> RaikoResult<Option<Vec<u8>>> {
        self.raw_header(number).await.map(Some)
    }

    /// Read an intermediate raw header. The collector checks both its height and hash.
    async fn linked_header(&self, number: u64, _hash: B256) -> RaikoResult<Bytes> {
        self.raw_header(number).await.map(Bytes::from)
    }

    /// Speculatively select a parent by height. Only use the result (including errors)
    /// if the selected hash matches the descendant's parent. Otherwise read by hash.
    async fn parent_candidate(&self, _number: u64) -> Option<(B256, RaikoResult<Bytes>)> {
        None
    }

    /// Ordered paths for an EIP-2935 jump. Sources without proof support can only walk parents.
    async fn history_proof(
        &self,
        _at_hash: B256,
        _target: u64,
    ) -> RaikoResult<Option<(B256, HistoryProof)>> {
        Ok(None)
    }

    async fn account_witness(
        &self,
        account: Address,
        slots: &[B256],
        block_hash: B256,
    ) -> RaikoResult<ExecutionWitness>;

    async fn fallback_keys(
        &self,
        inbox: Address,
        hash: B256,
        at_hash: B256,
        at_number: u64,
    ) -> RaikoResult<FallbackKeys>;

    /// Probe Q before trying the generation's own L1 block. Return `Ok(None)`
    /// only when the log search at Q is deferred until the origin is unavailable.
    /// An error means this source has exhausted its lookup at Q.
    async fn fallback_keys_at_reference(
        &self,
        inbox: Address,
        hash: B256,
        at_hash: B256,
        at_number: u64,
    ) -> RaikoResult<Option<FallbackKeys>> {
        self.fallback_keys(inbox, hash, at_hash, at_number)
            .await
            .map(Some)
    }
}

/// Bounded L1 execution RPC adapter for direct Etna witness collection.
#[derive(Clone)]
pub struct EtnaL1Provider {
    rpc: ReadRpc,
    max_fallback_log_blocks: Option<u64>,
}

impl EtnaL1Provider {
    /// Constructs a read-only L1 client. Omit the lookback to search through genesis,
    /// use zero for state only, or bound the total number of blocks searched.
    ///
    /// # Errors
    /// Returns an error when the RPC endpoint, timeout or response limit is invalid,
    /// or when the HTTP client cannot be constructed.
    pub fn new(
        endpoint: Url,
        timeout: Duration,
        max_response_bytes: usize,
        max_fallback_log_blocks: impl Into<Option<u64>>,
    ) -> RaikoResult<Self> {
        Ok(Self {
            rpc: ReadRpc::new(endpoint, timeout, max_response_bytes)?,
            max_fallback_log_blocks: max_fallback_log_blocks.into(),
        })
    }

    async fn selected_block(&self, number: u64) -> RaikoResult<Option<(B256, Box<RawValue>)>> {
        let Some(block) = self.rpc.block_by_number(U64::from(number)).await? else {
            return Ok(None);
        };
        // Serde also accepts positional structs. Check the raw JSON shape without
        // buffering the block's transactions and other unused fields.
        if !block.get().trim_start().starts_with('{') {
            return Err(l1_error("expected an L1 block object"));
        }
        let selected: BlockIdentity = serde_json::from_str(block.get())
            .map_err(|_| l1_error("malformed L1 block identity"))?;
        if selected.number != U64::from(number) {
            return Err(l1_error(format!(
                "selected block number mismatch at {number}"
            )));
        }
        Ok(Some((selected.hash, block)))
    }

    async fn fallback_keys_from_state(
        &self,
        inbox: Address,
        hash: B256,
        at_hash: B256,
    ) -> RaikoResult<FallbackKeys> {
        let data = Bytes::from(getFallbackKeysCall {}.abi_encode());
        let result: Bytes = self
            .rpc
            .request(
                "eth_call",
                (
                    json!({"to": inbox, "data": data}),
                    BlockId::hash_canonical(at_hash),
                ),
            )
            .await?;
        let keys = FallbackKeys::from_abi(&result).map_err(l1_error)?;
        if keys.hash() != hash {
            return Err(l1_error(format!(
                "fallback preimage {hash} unavailable at {at_hash}"
            )));
        }
        Ok(keys)
    }

    // Prefer the original RLP, including any future fork fields. Only re-encode
    // a known JSON header when the endpoint explicitly lacks the debug method.
    async fn checked_header(
        &self,
        number: u64,
        hash: B256,
        selected: Option<&RawValue>,
    ) -> RaikoResult<Bytes> {
        let raw = if let Some(raw) = self
            .rpc
            .request_if_supported("debug_getRawHeader", (hash,))
            .await?
        {
            raw
        } else {
            let block: JsonBlock = match selected {
                Some(block) => serde_json::from_str(block.get())
                    .map_err(|_| l1_error("malformed L1 block header"))?,
                None => {
                    self.rpc
                        .request("eth_getBlockByHash", (hash, false))
                        .await?
                }
            };
            if block.hash != hash
                || block.extra.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "totalDifficulty" | "size" | "uncles" | "transactions" | "withdrawals"
                    )
                })
            {
                return Err(l1_error("unexpected L1 block hash or unknown header field"));
            }
            Bytes::from(encode(block.header))
        };
        let header = L1HeaderView::from_raw(&raw).map_err(l1_error)?;
        if header.number() != number || header.hash() != hash {
            return Err(l1_error(format!(
                "raw header identity mismatch at {number}"
            )));
        }
        Ok(raw)
    }
}

#[derive(Deserialize)]
struct JsonBlock {
    hash: B256,
    #[serde(flatten)]
    header: Header,
    #[serde(flatten)]
    #[expect(
        clippy::zero_sized_map_values,
        reason = "serde flatten requires a map and only the extra field names matter"
    )]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct BlockIdentity {
    number: U64,
    hash: B256,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FallbackLog {
    address: Address,
    topics: Vec<B256>,
    data: Bytes,
    block_number: U64,
    #[serde(default)]
    removed: bool,
}

fn l1_error(message: impl std::fmt::Display) -> RaikoError {
    RaikoError::Preflight(format!("Etna L1: {message}"))
}

#[async_trait::async_trait]
impl EtnaL1Source for EtnaL1Provider {
    async fn raw_header(&self, number: u64) -> RaikoResult<Vec<u8>> {
        self.raw_header_if_available(number).await?.ok_or_else(|| {
            RaikoError::rpc_with_context(
                "eth_getBlockByNumber",
                format!("block {number} unavailable"),
            )
        })
    }

    async fn raw_header_if_available(&self, number: u64) -> RaikoResult<Option<Vec<u8>>> {
        let Some((hash, block)) = self.selected_block(number).await? else {
            return Ok(None);
        };
        let raw = self.checked_header(number, hash, Some(&block)).await?;
        Ok(Some(raw.to_vec()))
    }

    async fn parent_candidate(&self, number: u64) -> Option<(B256, RaikoResult<Bytes>)> {
        // An unavailable height lookup must not prevent a pinned read on the original fork.
        let (hash, block) = self.selected_block(number).await.ok()??;
        Some((hash, self.checked_header(number, hash, Some(&block)).await))
    }

    async fn linked_header(&self, number: u64, hash: B256) -> RaikoResult<Bytes> {
        self.checked_header(number, hash, None).await
    }

    async fn history_proof(
        &self,
        at_hash: B256,
        target: u64,
    ) -> RaikoResult<Option<(B256, HistoryProof)>> {
        let slot = B256::from(U256::from(target % HISTORY_WINDOW));
        let response: Option<EIP1186AccountProofResponse> = self
            .rpc
            .optional_request(
                "eth_getProof",
                (HISTORY_ADDRESS, [slot], BlockId::hash_canonical(at_hash)),
            )
            .await?;
        let Some(mut response) = response else {
            return Ok(None);
        };
        let storage = response
            .storage_proof
            .pop()
            .ok_or_else(|| l1_error("missing history slot"))?;
        if response.address != HISTORY_ADDRESS
            || !response.storage_proof.is_empty()
            || storage.key.as_b256() != slot
        {
            return Err(l1_error(format!(
                "history account or slot mismatch at {at_hash}"
            )));
        }
        // A deployment with a different history runtime can only use authenticated parents.
        if response.code_hash != HISTORY_CODE_HASH {
            return Ok(None);
        }
        Ok(Some((
            B256::from(storage.value),
            HistoryProof {
                nonce: response.nonce,
                balance: response.balance,
                storage_root: response.storage_hash,
                account_proof: response.account_proof,
                storage_proof: storage.proof,
            },
        )))
    }

    async fn account_witness(
        &self,
        account: Address,
        slots: &[B256],
        block_hash: B256,
    ) -> RaikoResult<ExecutionWitness> {
        let response: EIP1186AccountProofResponse = self
            .rpc
            .request(
                "eth_getProof",
                (account, slots, BlockId::hash_canonical(block_hash)),
            )
            .await?;
        if response.address != account
            || !response
                .storage_proof
                .iter()
                .map(|proof| proof.key.as_b256())
                .eq(slots.iter().copied())
        {
            return Err(l1_error(format!(
                "account or slot mismatch in proof for {account} at {block_hash}"
            )));
        }
        let state = response
            .account_proof
            .into_iter()
            .chain(
                response
                    .storage_proof
                    .into_iter()
                    .flat_map(|proof| proof.proof),
            )
            .map(WitnessStateNode::from_bytes)
            .collect();
        Ok(ExecutionWitness {
            state: ExecutionWitness::canonicalize_state_nodes(state),
            ..ExecutionWitness::default()
        })
    }

    async fn fallback_keys_at_reference(
        &self,
        inbox: Address,
        hash: B256,
        at_hash: B256,
        at_number: u64,
    ) -> RaikoResult<Option<FallbackKeys>> {
        // An explicit window includes its own state read and exhausts Q.
        // By default prefer an older starting point for the unbounded search.
        if self.max_fallback_log_blocks.is_some() {
            return self
                .fallback_keys(inbox, hash, at_hash, at_number)
                .await
                .map(Some);
        }
        Ok(self
            .fallback_keys_from_state(inbox, hash, at_hash)
            .await
            .ok())
    }

    async fn fallback_keys(
        &self,
        inbox: Address,
        hash: B256,
        at_hash: B256,
        at_number: u64,
    ) -> RaikoResult<FallbackKeys> {
        let state = self.fallback_keys_from_state(inbox, hash, at_hash).await;
        if state.is_ok() || self.max_fallback_log_blocks == Some(0) {
            return state;
        }
        let first = self
            .max_fallback_log_blocks
            .map_or(0, |n| at_number.saturating_sub(n - 1));
        let topics = [FALLBACK_KEYS_UPDATED, hash];
        // Retry a busy page in place without replaying the state read or earlier pages.
        let pages = self.rpc.with_default_retries();
        let mut to = at_number;
        loop {
            let from = to.saturating_sub(FALLBACK_LOG_PAGE_BLOCKS - 1).max(first);
            let logs: Vec<FallbackLog> = pages
                .request(
                    "eth_getLogs",
                    (json!({
                        "address": inbox,
                        "topics": topics,
                        "fromBlock": U64::from(from),
                        "toBlock": U64::from(to)
                    }),),
                )
                .await?;
            for log in logs {
                if log.address != inbox
                    || log.topics != topics
                    || log.removed
                    || !(U64::from(from)..=U64::from(to)).contains(&log.block_number)
                {
                    return Err(l1_error("fallback log lies outside the requested filter"));
                }
                if let Ok(keys) = FallbackKeys::from_abi(&log.data)
                    && keys.hash() == hash
                {
                    return Ok(keys);
                }
            }
            if from == first {
                break;
            }
            to = from - 1;
        }
        Err(l1_error(format!(
            "fallback preimage {hash} unavailable at {at_hash}"
        )))
    }
}
