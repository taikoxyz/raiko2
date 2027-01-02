//! Etna stages for the ordinary Raiko2 proof engine.

use std::{sync::Arc, time::Duration};

use alloy_primitives::{Address, B256, Bytes, keccak256};
pub use raiko2_guest_common::etna::{EtnaAcceptancePolicy, SP1_ETNA_MAX_BLOCKS};
use raiko2_pipeline::{
    NativeBackend, PipelineKey, PipelineSpec, Preflight, Validation, forks::etna::EtnaHostRequest,
};
use raiko2_primitives::{
    AggregationGuestInput, Proof, ProofContext, ProverConfig, RaikoError, RaikoResult,
};
use raiko2_provider::{
    NetworkProvider, Provider,
    etna::{EtnaCometSource, EtnaL1Source},
};

#[cfg(feature = "sp1")]
use crate::sp1::{EncodedSp1Range, Sp1EtnaProver};
use crate::{
    EtnaProveError, Prover, ProverProgressObserver,
    gaiko2::{EncodedEtnaRequest, Gaiko2Prover},
    remote_prover::{
        EtnaHostSources, Raiko2EtnaRequest, prepare_etna_request, verify_native_etna_request,
    },
};

/// Operator-owned fork profile and sources used by an Etna engine.
pub struct EtnaSpec {
    pub l2: NetworkProvider,
    pub comet: Box<dyn EtnaCometSource>,
    pub l1: Box<dyn EtnaL1Source>,
    pub policy: EtnaAcceptancePolicy,
    pub verifier: Address,
    pub l1_genesis_hash: B256,
    pub prepare_timeout: Duration,
    pub prover: EtnaProver,
}

impl EtnaSpec {
    /// Identifies the reviewed SGX profile and proof domain independently of transport endpoints.
    #[must_use]
    pub fn policy_hash(policy: &EtnaAcceptancePolicy, verifier: Address, l1_genesis: B256) -> B256 {
        // v6 tasks may contain an SGX signature issued without checking embedded commits.
        keccak256(Self::profile(
            b"raiko2-etna-devnet-v7",
            policy,
            verifier,
            l1_genesis,
        ))
    }

    /// Identifies the SP1 profile. The program hashes keep a proof from surviving a guest upgrade.
    #[must_use]
    pub fn sp1_policy_hash(
        policy: &EtnaAcceptancePolicy,
        verifier: Address,
        l1_genesis: B256,
        program_hashes: [B256; 2],
    ) -> B256 {
        let mut bytes = Self::profile(b"raiko2-etna-sp1-devnet-v1", policy, verifier, l1_genesis);
        for hash in program_hashes {
            bytes.extend_from_slice(hash.as_slice());
        }
        keccak256(bytes)
    }

    fn profile(
        domain: &[u8],
        policy: &EtnaAcceptancePolicy,
        verifier: Address,
        l1_genesis: B256,
    ) -> Vec<u8> {
        let mut bytes = domain.to_vec();
        bytes.extend_from_slice(l1_genesis.as_slice());
        bytes.extend_from_slice(&policy.chain.l1_chain_id.to_be_bytes::<32>());
        bytes.extend_from_slice(&policy.chain.l2_chain_id.to_be_bytes());
        bytes.extend_from_slice(policy.chain.inbox.as_slice());
        bytes.extend_from_slice(policy.chain.staking.as_slice());
        bytes.extend_from_slice(&policy.chain.unsettled_limit.to_be_bytes());
        bytes.extend_from_slice(verifier.as_slice());
        bytes
    }
}

fn wrong_fork() -> RaikoError {
    RaikoError::InvalidRequestConfig("Etna pipeline requires a compact Etna range".to_owned())
}

fn aggregation_unsupported() -> RaikoError {
    RaikoError::InvalidRequestConfig("Etna aggregation is unsupported".to_owned())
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
    type Prover = EtnaProver;
    type Backend = NativeBackend;
    type Provider = NetworkProvider;

    fn pipeline_key(&self) -> PipelineKey {
        match self.prover {
            EtnaProver::Sgx { .. } => PipelineKey::EtnaSgx,
            #[cfg(feature = "sp1")]
            EtnaProver::Sp1(_) => PipelineKey::EtnaSp1,
        }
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

    fn etna_policy_hash(&self) -> Option<B256> {
        let (policy, verifier, l1_genesis) = (&self.policy, self.verifier, self.l1_genesis_hash);
        Some(match &self.prover {
            EtnaProver::Sgx { .. } => Self::policy_hash(policy, verifier, l1_genesis),
            #[cfg(feature = "sp1")]
            EtnaProver::Sp1(prover) => {
                Self::sp1_policy_hash(policy, verifier, l1_genesis, prover.program_hashes())
            }
        })
    }

    #[cfg(feature = "sp1")]
    fn etna_range_input(&self, statement_hash: B256) -> Option<B256> {
        let chain_id = self.policy.chain.l2_chain_id;
        matches!(self.prover, EtnaProver::Sp1(_))
            .then(|| crate::sp1::etna_range_input(statement_hash, chain_id, self.verifier))
    }

    async fn preflight_etna(&self, job: &EtnaHostRequest) -> RaikoResult<Self::GuestInput> {
        let sources = EtnaHostSources {
            l2: &self.l2,
            comet: self.comet.as_ref(),
            l1: self.l1.as_ref(),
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

/// Backend that proves the Etna ranges of one engine.
pub enum EtnaProver {
    Sgx {
        client: Gaiko2Prover,
        max_blocks: usize,
    },
    #[cfg(feature = "sp1")]
    Sp1(Sp1EtnaProver),
}

/// Range input encoded for the backend that proves it.
pub enum EncodedEtnaRange {
    Sgx(EncodedEtnaRequest),
    #[cfg(feature = "sp1")]
    Sp1(EncodedSp1Range),
}

#[cfg(feature = "test-utils")]
impl EncodedEtnaRange {
    /// A range without any bytes, for provers that only return an error.
    #[must_use]
    pub fn empty() -> Self {
        Self::Sgx(EncodedEtnaRequest::empty())
    }
}

#[cfg_attr(not(feature = "sp1"), allow(unused_variables))]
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

    fn encode_etna(&self, input: Self::GuestInput) -> RaikoResult<EncodedEtnaRange> {
        match self {
            Self::Sgx { client, max_blocks } => client
                .encode_etna_request(&input, *max_blocks)
                .map(EncodedEtnaRange::Sgx),
            #[cfg(feature = "sp1")]
            Self::Sp1(_) => EncodedSp1Range::new(input).map(EncodedEtnaRange::Sp1),
        }
    }

    #[cfg(feature = "sp1")]
    async fn finished_etna_range(
        &self,
        range_input: B256,
        config: &ProverConfig,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<Option<Proof>, EtnaProveError> {
        match self {
            Self::Sgx { .. } => Ok(None),
            Self::Sp1(prover) => prover.finished_range(range_input, config, observer).await,
        }
    }

    async fn prove_etna_encoded(
        &self,
        input: EncodedEtnaRange,
        config: &ProverConfig,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<Proof, EtnaProveError> {
        match (self, input) {
            (Self::Sgx { client, .. }, EncodedEtnaRange::Sgx(input)) => {
                Ok(client.prove_encoded_etna_request(input).await?)
            }
            #[cfg(feature = "sp1")]
            (Self::Sp1(prover), EncodedEtnaRange::Sp1(input)) => {
                prover.prove_range(input, config, observer).await
            }
            #[cfg(feature = "sp1")]
            _ => Err(wrong_fork().into()),
        }
    }

    async fn wrap_etna_range(
        &self,
        input: AggregationGuestInput,
        config: &ProverConfig,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<Proof, EtnaProveError> {
        match self {
            Self::Sgx { .. } => Err(aggregation_unsupported().into()),
            #[cfg(feature = "sp1")]
            Self::Sp1(prover) => prover.wrap_range(input, config, observer).await,
        }
    }

    async fn aggregate(
        &self,
        _input: AggregationGuestInput,
        _config: &ProverConfig,
        _backend: &NativeBackend,
    ) -> RaikoResult<Proof> {
        Err(aggregation_unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::U256;

    #[test]
    fn sp1_policy_hash_binds_the_verifier_and_both_programs() {
        let policy = EtnaAcceptancePolicy::devnet(
            U256::from(1),
            2,
            Address::repeat_byte(3),
            Address::repeat_byte(4),
            5,
            6,
        );
        let genesis = B256::repeat_byte(7);
        let verifier = Address::repeat_byte(8);
        let [range, wrapper] = [B256::repeat_byte(9), B256::repeat_byte(10)];
        let other = B256::repeat_byte(11);
        let sp1 =
            |verifier, programs| EtnaSpec::sp1_policy_hash(&policy, verifier, genesis, programs);
        let hashes = [
            EtnaSpec::policy_hash(&policy, verifier, genesis),
            sp1(verifier, [range, wrapper]),
            sp1(Address::repeat_byte(12), [range, wrapper]),
            sp1(verifier, [other, wrapper]),
            sp1(verifier, [range, other]),
            sp1(verifier, [wrapper, range]),
            EtnaSpec::sp1_policy_hash(&policy, verifier, other, [range, wrapper]),
        ];
        for (index, hash) in hashes.iter().enumerate() {
            assert!(!hashes[..index].contains(hash), "hash {index} collides");
        }
        assert_eq!(hashes[1], sp1(verifier, [range, wrapper]));
    }
}
