use alloy::eips::BlockNumberOrTag;
use alloy_json_rpc::RpcRecv;
use alloy_rpc_types_eth::{Block as AlloyBlock, Header as AlloyHeader};
use raiko2_primitives::{RaikoError, RaikoResult};
use reth_ethereum_primitives::Block as RethBlock;

use super::RpcL2Provider;

const BLOCK_BATCH_SIZE: usize = 32;

impl RpcL2Provider {
    pub(super) async fn fetch_blocks(&self, block_numbers: &[u64]) -> RaikoResult<Vec<RethBlock>> {
        let blocks = self
            .fetch_by_number::<AlloyBlock>(block_numbers, true, "")
            .await?;
        Ok(blocks.into_iter().map(Into::into).collect())
    }

    pub(super) async fn fetch_headers(
        &self,
        block_numbers: &[u64],
    ) -> RaikoResult<Vec<AlloyHeader>> {
        self.fetch_by_number(block_numbers, false, " header").await
    }

    /// `kind` completes the word "block" in error messages.
    async fn fetch_by_number<T: RpcRecv>(
        &self,
        block_numbers: &[u64],
        full_transactions: bool,
        kind: &str,
    ) -> RaikoResult<Vec<T>> {
        let mut results = Vec::with_capacity(block_numbers.len());
        for chunk in block_numbers.chunks(BLOCK_BATCH_SIZE) {
            let mut batch = self.client.new_batch();
            let mut requests = Vec::with_capacity(chunk.len());
            for &block_number in chunk {
                requests.push((
                    block_number,
                    Box::pin(
                        batch
                            .add_call::<_, Option<T>>(
                                "eth_getBlockByNumber",
                                &(BlockNumberOrTag::from(block_number), full_transactions),
                            )
                            .map_err(|_| {
                                RaikoError::RPC(
                                    "failed adding eth_getBlockByNumber call to batch".to_owned(),
                                )
                            })?,
                    ),
                ));
            }

            batch.send().await.map_err(|e| {
                RaikoError::RPC(format!(
                    "error sending eth_getBlockByNumber{kind} batch for blocks {chunk:?}: {e}"
                ))
            })?;

            for (block_number, request) in requests {
                let result = request.await.map_err(|e| {
                    RaikoError::RPC(format!(
                        "error collecting eth_getBlockByNumber{kind} for block {block_number}: {e}"
                    ))
                })?;
                results.push(result.ok_or_else(|| {
                    RaikoError::RPC(format!("block{kind} {block_number} not found"))
                })?);
            }
        }

        Ok(results)
    }
}
