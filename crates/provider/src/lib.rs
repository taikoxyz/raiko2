#![allow(missing_docs)]
#![allow(unreachable_pub)]
#![allow(clippy::redundant_pub_crate)]

#[cfg(feature = "etna-host")]
pub mod etna;
pub mod network;
pub mod on_the_spot_witness;
pub mod rpc;

use alloy::consensus::Header;
use alloy_primitives::{Address, B256, Bytes, map::AddressMap};
use alloy_trie::TrieAccount;
use raiko2_primitives::{ChainSpec, ExecutionWitness, RaikoError, RaikoResult, WitnessStateNode};
use raiko2_protocol::{BlobProofType, InputDataSource};
use raiko2_protocol_shasta::shasta::ShastaEventData;
use reth_ethereum_primitives::Block;

pub use network::{L2ProviderKind, NetworkProvider, fetch_l2_blocks, fetch_l2_headers};
pub use rpc::{DEFAULT_RPC_TIMEOUT_MS, RpcClientConfig, RpcRetryConfig};

pub type AccountStateMaps = Vec<AddressMap<TrieAccount>>;
pub type AccountProofWitnessNodes = Vec<Vec<WitnessStateNode>>;
pub type StorageProofTargets = Vec<Vec<(Address, Vec<B256>)>>;

/// The `Provider` trait defines asynchronous methods for batch retrieval of blockchain data.
///
/// Implementors of this trait are responsible for providing access to blocks, accounts, and execution witnesses
/// for given block numbers and account addresses.
///
/// # Methods
///
/// - [`batch_blocks`]: Fetches a batch of blocks corresponding to the provided block numbers.
/// - [`batch_accounts`]: Fetches account state data for multiple blocks and sets of addresses.
/// - [`batch_witnesses`]: Fetches execution witnesses for a batch of blocks.
/// - [`batch_l1_headers`]: Fetches L1 headers required for Shasta anchor linkage validation.
///
/// All methods return a [`RaikoResult`] wrapping the respective data type.
#[async_trait::async_trait]
#[expect(
    clippy::double_must_use,
    reason = "async-trait adds must_use to already must-use boxed futures"
)]
pub trait Provider: Send + Sync {
    async fn batch_blocks(&self, blocks: &[u64]) -> RaikoResult<Vec<Block>>;

    /// Fetches L2 consensus headers in the requested order.
    ///
    /// Providers without a separate header method can use their existing block source.
    async fn batch_l2_headers(&self, blocks: &[u64]) -> RaikoResult<Vec<Header>> {
        self.batch_blocks(blocks)
            .await
            .map(|blocks| blocks.into_iter().map(|block| block.header).collect())
    }

    async fn batch_accounts(
        &self,
        blocks: &[u64],
        accounts: &[Vec<Address>],
    ) -> RaikoResult<Vec<AddressMap<TrieAccount>>>;

    async fn batch_accounts_with_proof_witnesses(
        &self,
        blocks: &[u64],
        accounts: &[Vec<Address>],
    ) -> RaikoResult<(Vec<AddressMap<TrieAccount>>, Vec<Vec<WitnessStateNode>>)> {
        let account_states = self.batch_accounts(blocks, accounts).await?;
        Ok((account_states, vec![Vec::new(); blocks.len()]))
    }

    async fn batch_storage_proof_witnesses(
        &self,
        blocks: &[u64],
        _targets: &StorageProofTargets,
    ) -> RaikoResult<Vec<Vec<WitnessStateNode>>> {
        Ok(vec![Vec::new(); blocks.len()])
    }

    async fn batch_witnesses(&self, blocks: &[u64]) -> RaikoResult<Vec<ExecutionWitness>>;

    /// Start a fresh code cache for one Etna range. Other providers retain batch reads.
    #[cfg(feature = "etna-host")]
    fn etna_witness_reader(&self) -> Option<network::EtnaWitnessReader<'_>> {
        None
    }

    async fn batch_witnesses_with_tx_lists(
        &self,
        _blocks: &[u64],
        _tx_lists: &[Bytes],
    ) -> RaikoResult<Vec<ExecutionWitness>> {
        Err(RaikoError::FeatureNotSupportedError(
            "provider does not support tx-list execution witnesses".to_string(),
        ))
    }

    async fn batch_l1_headers(&self, blocks: &[u64]) -> RaikoResult<Vec<Header>>;

    async fn shasta_proposal_event(
        &self,
        _l1_contract: Address,
        _l1_inclusion_block_number: u64,
        _proposal_id: u64,
    ) -> RaikoResult<ShastaEventData> {
        Err(raiko2_primitives::RaikoError::InvalidRequestConfig(
            "provider does not support Shasta proposal event lookup".to_string(),
        ))
    }

    async fn shasta_data_sources(
        &self,
        _l1_chain_spec: &ChainSpec,
        _proposal_event: &ShastaEventData,
        _blob_proof_type: BlobProofType,
    ) -> RaikoResult<Vec<InputDataSource>> {
        Err(raiko2_primitives::RaikoError::InvalidRequestConfig(
            "provider does not support canonical Shasta data source lookup".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::{Bytes, U256};

    /// Mock provider for testing.
    pub(crate) struct MockProvider {
        pub blocks: Vec<Block>,
    }

    #[async_trait::async_trait]
    impl Provider for MockProvider {
        async fn batch_blocks(&self, block_numbers: &[u64]) -> RaikoResult<Vec<Block>> {
            Ok(self
                .blocks
                .iter()
                .filter(|b| block_numbers.contains(&b.header.number))
                .cloned()
                .collect())
        }

        async fn batch_accounts(
            &self,
            _blocks: &[u64],
            _accounts: &[Vec<Address>],
        ) -> RaikoResult<Vec<AddressMap<TrieAccount>>> {
            Ok(vec![])
        }

        async fn batch_witnesses(&self, _blocks: &[u64]) -> RaikoResult<Vec<ExecutionWitness>> {
            Ok(vec![])
        }

        async fn batch_l1_headers(&self, blocks: &[u64]) -> RaikoResult<Vec<Header>> {
            Ok(self
                .blocks
                .iter()
                .filter(|b| blocks.contains(&b.header.number))
                .map(|b| b.header.clone())
                .collect())
        }
    }

    #[test]
    fn test_trie_account_fields() {
        let account = TrieAccount {
            nonce: 1,
            balance: U256::from(100),
            storage_root: alloy_primitives::FixedBytes::default(),
            code_hash: alloy_primitives::FixedBytes::default(),
        };

        assert_eq!(account.nonce, 1);
        assert_eq!(account.balance, U256::from(100));
    }

    #[tokio::test]
    async fn test_mock_provider_empty() -> Result<(), Box<dyn std::error::Error>> {
        let provider = MockProvider { blocks: vec![] };
        let blocks = provider.batch_blocks(&[1, 2, 3]).await?;
        assert!(blocks.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn test_mock_provider_accounts() -> Result<(), Box<dyn std::error::Error>> {
        let provider = MockProvider { blocks: vec![] };
        let accounts = provider
            .batch_accounts(&[1], &[vec![Address::ZERO]])
            .await?;
        assert!(accounts.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn test_mock_provider_witnesses() -> Result<(), Box<dyn std::error::Error>> {
        let provider = MockProvider { blocks: vec![] };
        let witnesses = provider.batch_witnesses(&[1]).await?;
        assert!(witnesses.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn test_mock_provider_tx_list_witnesses_fail_fast_when_unsupported() {
        let provider = MockProvider { blocks: vec![] };
        let err = provider
            .batch_witnesses_with_tx_lists(&[1], &[Bytes::from_static(&[0xc0])])
            .await
            .expect_err("default tx-list witness support must fail fast");

        assert!(
            err.to_string()
                .contains("provider does not support tx-list execution witnesses"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn test_mock_provider_l1_headers() -> Result<(), Box<dyn std::error::Error>> {
        let provider = MockProvider { blocks: vec![] };
        let headers = provider.batch_l1_headers(&[1]).await?;
        assert!(headers.is_empty());
        Ok(())
    }
}
