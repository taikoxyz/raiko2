//! Etna stages for the ordinary Raiko2 proof engine.

use std::time::Duration;

use alloy_primitives::{Address, B256, Bytes, keccak256};
pub use raiko2_guest_common::etna::EtnaAcceptancePolicy;
use raiko2_pipeline::{
    NativeBackend, NoopManifestBuilder, PipelineKey, PipelineSpec, Preflight, Validation,
    forks::etna::EtnaHostRequest,
};
use raiko2_primitives::{
    AggregationGuestInput, Proof, ProofContext, ProverConfig, RaikoError, RaikoResult,
};
use raiko2_provider::{
    NetworkProvider, Provider,
    etna::{EtnaCometSource, EtnaL1Source, history::EtnaHistorySource},
};

use crate::{
    Prover,
    gaiko2::{EncodedEtnaRequest, Gaiko2Prover},
    remote_prover::{
        EtnaHostSources, Raiko2EtnaRequest, prepare_etna_request, verify_native_etna_request,
    },
};

/// Operator-owned fork profile and sources used by an Etna SGX engine.
pub struct EtnaSpec {
    pub l2: NetworkProvider,
    pub comet: Box<dyn EtnaCometSource>,
    pub l1: Box<dyn EtnaL1Source>,
    pub history: Box<dyn EtnaHistorySource>,
    pub policy: EtnaAcceptancePolicy,
    pub verifier: Address,
    pub l1_genesis_hash: B256,
    pub prepare_timeout: Duration,
    pub prover: EtnaProver,
}

impl EtnaSpec {
    /// Identifies the reviewed profile and proof domain independently of transport endpoints.
    #[must_use]
    pub fn policy_hash(policy: &EtnaAcceptancePolicy, verifier: Address, l1_genesis: B256) -> B256 {
        let mut bytes = b"raiko2-etna-devnet-v1".to_vec();
        bytes.extend_from_slice(l1_genesis.as_slice());
        bytes.extend_from_slice(&policy.chain.l1_chain_id.to_be_bytes::<32>());
        bytes.extend_from_slice(&policy.chain.l2_chain_id.to_be_bytes());
        bytes.extend_from_slice(policy.chain.inbox.as_slice());
        bytes.extend_from_slice(policy.chain.staking.as_slice());
        bytes.extend_from_slice(&policy.chain.unsettled_limit.to_be_bytes());
        bytes.extend_from_slice(verifier.as_slice());
        keccak256(bytes)
    }
}

fn wrong_fork() -> RaikoError {
    RaikoError::InvalidRequestConfig("Etna pipeline requires a compact Etna range".to_owned())
}

#[async_trait::async_trait]
impl Preflight for EtnaSpec {
    type Input = Raiko2EtnaRequest;

    async fn preflight<P: Provider>(
        &self,
        _ctx: &ProofContext,
        _provider: &P,
    ) -> RaikoResult<Self::Input> {
        Err(wrong_fork())
    }
}

impl Validation for EtnaSpec {
    type Input = Raiko2EtnaRequest;

    fn validate(&self, _ctx: &ProofContext, _input: &Self::Input) -> RaikoResult<()> {
        Err(wrong_fork())
    }
}

impl PipelineSpec for EtnaSpec {
    type GuestInput = Raiko2EtnaRequest;
    type Preflight = Self;
    type Validation = Self;
    type ManifestBuilder = NoopManifestBuilder;
    type Prover = EtnaProver;
    type Backend = NativeBackend;
    type Provider = NetworkProvider;

    fn pipeline_key(&self) -> PipelineKey {
        PipelineKey::EtnaSgx
    }
    fn prover(&self) -> &Self::Prover {
        &self.prover
    }
    fn backend(&self) -> &Self::Backend {
        &NativeBackend
    }
    fn provider(&self) -> &Self::Provider {
        &self.l2
    }
    fn preflight(&self) -> &Self::Preflight {
        self
    }
    fn validation(&self) -> &Self::Validation {
        self
    }
    fn manifest_builder(&self) -> &Self::ManifestBuilder {
        &NoopManifestBuilder
    }

    fn etna_policy_hash(&self) -> Option<B256> {
        Some(Self::policy_hash(
            &self.policy,
            self.verifier,
            self.l1_genesis_hash,
        ))
    }

    async fn preflight_etna(&self, job: &EtnaHostRequest) -> RaikoResult<Self::GuestInput> {
        let sources = EtnaHostSources {
            l2: &self.l2,
            comet: self.comet.as_ref(),
            l1: self.l1.as_ref(),
            history: self.history.as_ref(),
        };
        tokio::time::timeout(self.prepare_timeout, async {
            if keccak256(sources.l1.raw_header(0).await?) != self.l1_genesis_hash {
                return Err(RaikoError::InvalidRequestConfig(
                    "Etna L1 source does not match the supported devnet genesis".to_owned(),
                ));
            }
            prepare_etna_request(job, &sources, &self.policy, self.verifier).await
        })
        .await
        .map_err(|_| RaikoError::RPC("Etna preflight deadline elapsed".to_owned()))?
    }

    fn validate_etna(&self, input: &Self::GuestInput) -> RaikoResult<()> {
        verify_native_etna_request(input, &self.policy)
    }
}

/// Adapts the existing Gaiko2 Etna sender to the ordinary proving stage.
pub struct EtnaProver {
    pub client: Gaiko2Prover,
    pub max_blocks: usize,
}

#[async_trait::async_trait]
impl Prover<NativeBackend> for EtnaProver {
    type GuestInput = Raiko2EtnaRequest;

    fn encode(&self, _input: &Self::GuestInput, _config: &ProverConfig) -> RaikoResult<Bytes> {
        Err(wrong_fork())
    }

    async fn prove_encoded(
        &self,
        _input: Bytes,
        _config: &ProverConfig,
        _backend: &NativeBackend,
    ) -> RaikoResult<Proof> {
        Err(wrong_fork())
    }

    fn encode_etna(&self, input: &Self::GuestInput) -> RaikoResult<EncodedEtnaRequest> {
        self.client.encode_etna_request(input, self.max_blocks)
    }

    async fn prove_etna_encoded(&self, input: EncodedEtnaRequest) -> RaikoResult<Proof> {
        self.client.prove_encoded_etna_request(input).await
    }

    async fn aggregate(
        &self,
        _input: AggregationGuestInput,
        _config: &ProverConfig,
        _backend: &NativeBackend,
    ) -> RaikoResult<Proof> {
        Err(RaikoError::InvalidRequestConfig(
            "Etna aggregation is unsupported".to_owned(),
        ))
    }
}
