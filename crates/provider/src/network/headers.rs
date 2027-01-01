use alloy::{consensus::Header, eips::BlockNumberOrTag, providers::Provider as AlloyProvider};
use alloy_primitives::{Address, Log as PrimitiveLog};
use alloy_rpc_types_eth::Filter;
use alloy_sol_types::SolEvent;
use futures::{StreamExt, TryStreamExt, stream};
use raiko2_primitives::{RaikoError, RaikoResult};
use raiko2_protocol_shasta::shasta::{Proposed, ShastaEventData};

use super::NetworkProvider;

const L1_HEADER_CONCURRENCY: usize = 16;

impl NetworkProvider {
    pub(crate) async fn fetch_l1_header(&self, block_number: u64) -> RaikoResult<Header> {
        let rpc_block = self
            .l1_provider
            .get_block(BlockNumberOrTag::from(block_number).into())
            .await
            .map_err(|e| {
                RaikoError::RPC(format!(
                    "eth_getBlockByNumber failed for L1 block {block_number}: {e}"
                ))
            })?
            .ok_or_else(|| RaikoError::RPC(format!("L1 block {block_number} not found")))?;
        Ok(rpc_block.header.clone().into())
    }

    pub(crate) async fn fetch_l1_headers(&self, block_numbers: &[u64]) -> RaikoResult<Vec<Header>> {
        stream::iter(block_numbers.iter().copied())
            .map(|block_number| async move { self.fetch_l1_header(block_number).await })
            .buffered(L1_HEADER_CONCURRENCY)
            .try_collect()
            .await
    }

    pub(crate) async fn fetch_shasta_proposal_event(
        &self,
        l1_contract: Address,
        l1_inclusion_block_number: u64,
        proposal_id: u64,
    ) -> RaikoResult<ShastaEventData> {
        if l1_inclusion_block_number == 0 {
            return Err(RaikoError::InvalidRequestConfig(
                "shasta_l1_inclusion_block_number must be greater than zero".to_string(),
            ));
        }

        // Look the logs up by hash: a node without this block returns an error, which the caller
        // retries. An empty result then means that the block does not contain the event.
        let inclusion_header = self.fetch_l1_header(l1_inclusion_block_number).await?;
        let filter = Filter::new()
            .address(l1_contract)
            .at_block_hash(inclusion_header.hash_slow())
            .event_signature(Proposed::SIGNATURE_HASH);
        let logs = self.l1_provider.get_logs(&filter).await.map_err(|e| {
            RaikoError::RPC(format!(
                "eth_getLogs failed for Shasta proposal event lookup at L1 block {l1_inclusion_block_number}: {e}"
            ))
        })?;

        for log in logs {
            let Some(log_struct) = PrimitiveLog::new(
                log.address(),
                log.topics().to_vec(),
                log.data().data.clone(),
            ) else {
                return Err(RaikoError::Preflight(
                    "failed to decode Shasta proposal log envelope".to_string(),
                ));
            };
            let event = Proposed::decode_log(&log_struct).map_err(|e| {
                RaikoError::Preflight(format!("failed to decode Shasta proposal log: {e}"))
            })?;
            if event.data.id.to::<u64>() != proposal_id {
                continue;
            }

            let mut event_data =
                ShastaEventData::from_proposal_event(&event.data).map_err(|e| {
                    RaikoError::Preflight(format!("failed to convert Shasta proposal event: {e}"))
                })?;
            let origin_block_number = l1_inclusion_block_number - 1;
            let origin_header = self.fetch_l1_header(origin_block_number).await?;
            event_data.proposal.originBlockNumber =
                origin_block_number.try_into().map_err(|_| {
                    RaikoError::Preflight(format!(
                        "Shasta origin block number {origin_block_number} does not fit in uint48"
                    ))
                })?;
            event_data.proposal.originBlockHash = origin_header.hash_slow();
            event_data.proposal.timestamp =
                inclusion_header.timestamp.try_into().map_err(|_| {
                    RaikoError::Preflight(format!(
                        "Shasta inclusion timestamp {} does not fit in uint48",
                        inclusion_header.timestamp
                    ))
                })?;
            return Ok(event_data);
        }

        Err(RaikoError::Preflight(format!(
            "Shasta proposal event for proposal_id {proposal_id} not found in L1 block {l1_inclusion_block_number}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use alloy_primitives::{B256, aliases::U48};
    use alloy_rpc_types_eth::{Block, Header as RpcHeader};
    use httpmock::{Method::POST, MockServer};
    use serde_json::{Value, json};

    use super::*;
    use crate::{L2ProviderKind, RpcClientConfig};

    const PROPOSAL_ID: u64 = 7;
    const INBOX: Address = Address::repeat_byte(1);

    fn header(number: u64) -> Header {
        Header {
            number,
            timestamp: 1_000 + number,
            ..Header::default()
        }
    }

    fn block(number: u64) -> Value {
        let block: Block = Block {
            header: RpcHeader::new(header(number)),
            ..Default::default()
        };
        json!({ "result": block })
    }

    fn proposed_log(proposal_id: u64) -> Value {
        let event = Proposed {
            id: proposal_id.try_into().expect("uint48"),
            proposer: Address::repeat_byte(2),
            parentProposalHash: B256::repeat_byte(3),
            endOfSubmissionWindowTimestamp: U48::ZERO,
            basefeeSharingPctg: 0,
            sources: Vec::new(),
        }
        .encode_log_data();
        json!({ "address": INBOX, "topics": event.topics(), "data": event.data, "removed": false })
    }

    /// Looks up the event in L1 block 100. The client sends one call per request, with IDs from 0.
    async fn lookup(responses: &[(&str, Value)]) -> RaikoResult<ShastaEventData> {
        let server = MockServer::start_async().await;
        for (id, (call, response)) in responses.iter().enumerate() {
            let mut response = response.clone();
            response["jsonrpc"] = json!("2.0");
            response["id"] = json!(id);
            server.mock(|when, then| {
                when.method(POST).body_contains(*call);
                then.status(200).json_body(response);
            });
        }
        let endpoint = server.base_url();
        NetworkProvider::new_pair_with_l2_provider_kind_and_chain_specs_and_config(
            &endpoint,
            &endpoint,
            L2ProviderKind::Reth,
            None,
            None,
            &RpcClientConfig::default(),
        )?
        .fetch_shasta_proposal_event(INBOX, 100, PROPOSAL_ID)
        .await
    }

    #[tokio::test]
    async fn proposal_event_is_read_from_the_inclusion_block_hash() {
        let hash = format!(r#""blockHash":"{}""#, header(100).hash_slow());
        let logs = json!({ "result": [proposed_log(PROPOSAL_ID - 1), proposed_log(PROPOSAL_ID)] });
        let event = lookup(&[("0x64", block(100)), (&hash, logs), ("0x63", block(99))])
            .await
            .expect("event in the inclusion block");

        assert_eq!(event.proposal.id.to::<u64>(), PROPOSAL_ID);
        assert_eq!(event.proposal.timestamp.to::<u64>(), 1_100);
        assert_eq!(event.proposal.originBlockNumber.to::<u64>(), 99);
        assert_eq!(event.proposal.originBlockHash, header(99).hash_slow());
    }

    #[tokio::test]
    async fn missing_proposal_event_fails_without_retry() {
        let logs = json!({ "result": [proposed_log(PROPOSAL_ID - 1)] });
        let err = lookup(&[("0x64", block(100)), ("eth_getLogs", logs)])
            .await
            .expect_err("the block does not contain the event");

        assert!(matches!(err, RaikoError::Preflight(_)), "{err}");
    }

    #[tokio::test]
    async fn lagging_l1_node_stays_retryable() {
        let unknown_block = json!({ "error": { "code": -32000, "message": "unknown block" } });
        for responses in [
            vec![("0x64", json!({ "result": null }))],
            vec![("0x64", block(100)), ("eth_getLogs", unknown_block)],
        ] {
            let err = lookup(&responses).await.expect_err("node lacks the block");
            assert!(matches!(err, RaikoError::RPC(_)), "{err}");
        }
    }
}
