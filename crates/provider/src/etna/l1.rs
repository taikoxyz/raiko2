//! Exact-hash L1 reads for Etna history and the existing MPT witness format.

use std::time::Duration;

use alloy::eips::BlockId;
use alloy_primitives::{Address, B256, Bytes, U64};
use alloy_rpc_types_eth::EIP1186AccountProofResponse;
use alloy_sol_types::SolCall;
use etna_core::{
    fallback::{FALLBACK_KEYS_UPDATED, FallbackKeys, getFallbackKeysCall},
    l1_header::L1HeaderView,
};
use raiko2_primitives::{ExecutionWitness, RaikoError, RaikoResult, WitnessStateNode};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use super::rpc::ReadRpc;

/// Direct raw headers, historical account/storage openings and fallback preimages.
#[async_trait::async_trait]
#[expect(
    clippy::double_must_use,
    reason = "async-trait adds must_use to already must-use boxed futures"
)]
pub trait EtnaL1Source: Send + Sync {
    async fn raw_header(&self, number: u64) -> RaikoResult<Vec<u8>>;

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
}

/// Bounded L1 execution RPC adapter for direct Etna witness collection.
#[derive(Clone)]
pub struct EtnaL1Provider {
    rpc: ReadRpc,
    max_fallback_log_blocks: u64,
}

impl EtnaL1Provider {
    /// Constructs a read-only L1 client. A zero log bound enables only the historical getter.
    ///
    /// # Errors
    /// Returns an error when the RPC endpoint, timeout or response limit is invalid,
    /// or when the HTTP client cannot be constructed.
    pub fn new(
        endpoint: Url,
        timeout: Duration,
        max_response_bytes: usize,
        max_fallback_log_blocks: u64,
    ) -> RaikoResult<Self> {
        Ok(Self {
            rpc: ReadRpc::new(endpoint, timeout, max_response_bytes)?,
            max_fallback_log_blocks,
        })
    }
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
        let selected: BlockIdentity = self
            .rpc
            .request("eth_getBlockByNumber", (U64::from(number), false))
            .await?;
        let raw: Bytes = self
            .rpc
            .request("debug_getRawHeader", (selected.hash,))
            .await?;
        let header = L1HeaderView::from_raw(&raw).map_err(l1_error)?;
        if selected.number != U64::from(number)
            || header.number() != number
            || header.hash() != selected.hash
        {
            return Err(l1_error(format!(
                "raw header identity mismatch at {number}"
            )));
        }
        Ok(raw.to_vec())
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

    async fn fallback_keys(
        &self,
        inbox: Address,
        hash: B256,
        at_hash: B256,
        at_number: u64,
    ) -> RaikoResult<FallbackKeys> {
        let data = Bytes::from(getFallbackKeysCall {}.abi_encode());
        let result: RaikoResult<Bytes> = self
            .rpc
            .request(
                "eth_call",
                (
                    json!({"to": inbox, "data": data}),
                    BlockId::hash_canonical(at_hash),
                ),
            )
            .await;
        if let Ok(keys) = result.and_then(|data| FallbackKeys::from_abi(&data).map_err(l1_error))
            && keys.hash() == hash
        {
            return Ok(keys);
        }

        if let Some(offset) = self.max_fallback_log_blocks.checked_sub(1) {
            let first = at_number.saturating_sub(offset);
            let topics = [FALLBACK_KEYS_UPDATED, hash];
            let logs: Vec<FallbackLog> = self
                .rpc
                .request(
                    "eth_getLogs",
                    (json!({
                        "address": inbox,
                        "topics": topics,
                        "fromBlock": U64::from(first),
                        "toBlock": U64::from(at_number)
                    }),),
                )
                .await?;
            for log in logs {
                if log.address != inbox
                    || log.topics != topics
                    || log.removed
                    || !(U64::from(first)..=U64::from(at_number)).contains(&log.block_number)
                {
                    return Err(l1_error("fallback log lies outside the requested filter"));
                }
                if let Ok(keys) = FallbackKeys::from_abi(&log.data)
                    && keys.hash() == hash
                {
                    return Ok(keys);
                }
            }
        }
        Err(l1_error(format!(
            "fallback preimage {hash} unavailable at {at_hash}"
        )))
    }
}
