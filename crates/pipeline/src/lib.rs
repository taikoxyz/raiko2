#![allow(async_fn_in_trait)]
#![allow(missing_docs)]
#![allow(unreachable_pub)]
#![allow(clippy::redundant_pub_crate)]

//! Raiko2 Pipeline - hardfork-specific pipeline specs.

use raiko2_primitives::{ProofContext, ProofType, RaikoError, RaikoResult};
use raiko2_provider::Provider;
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr, sync::Arc};

pub mod forks;
mod pipeline;

pub use pipeline::Pipeline;

/// Proof stage selector for hardfork-specific programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofStage {
    Proposal,
    Aggregation,
}

/// Pipeline stage selector for tracking progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PipelineStage {
    Preflight,
    Validation,
    Encode,
    Prove,
    Aggregate,
}

/// Pipeline identifier for routing requests to the right engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PipelineKey {
    ShastaRisc0,
    ShastaSp1,
    ShastaNative,
    ShastaSgx,
    ShastaSgxGeth,
    EtnaSgx,
    EtnaSp1,
}

impl PipelineKey {
    pub const ALL: [Self; 7] = [
        Self::ShastaRisc0,
        Self::ShastaSp1,
        Self::ShastaNative,
        Self::ShastaSgx,
        Self::ShastaSgxGeth,
        Self::EtnaSgx,
        Self::EtnaSp1,
    ];

    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            PipelineKey::ShastaRisc0 => "shasta-risc0-local",
            PipelineKey::ShastaSp1 => "shasta-sp1-local",
            PipelineKey::ShastaNative => "shasta-native-local",
            PipelineKey::ShastaSgx => "shasta-sgx-remote",
            PipelineKey::ShastaSgxGeth => "shasta-sgxgeth-remote",
            PipelineKey::EtnaSgx => "etna-sgx-remote",
            PipelineKey::EtnaSp1 => "etna-sp1-local",
        }
    }

    #[must_use]
    pub const fn route(self) -> PipelineRoute {
        match self {
            Self::ShastaRisc0 => PipelineRoute::new(GuestSystem::Risc0, RunnerKind::Local),
            Self::ShastaSp1 | Self::EtnaSp1 => {
                PipelineRoute::new(GuestSystem::Sp1, RunnerKind::Local)
            }
            Self::ShastaNative => PipelineRoute::new(GuestSystem::Native, RunnerKind::Local),
            Self::ShastaSgx | Self::EtnaSgx => {
                PipelineRoute::new(GuestSystem::Sgx, RunnerKind::Remote)
            }
            Self::ShastaSgxGeth => PipelineRoute::new(GuestSystem::SgxGeth, RunnerKind::Remote),
        }
    }

    #[must_use]
    pub const fn proof_type(self) -> ProofType {
        match self {
            Self::ShastaRisc0 => ProofType::Risc0,
            Self::ShastaSp1 | Self::EtnaSp1 => ProofType::Sp1,
            Self::ShastaNative => ProofType::Native,
            Self::ShastaSgx | Self::EtnaSgx => ProofType::Sgx,
            Self::ShastaSgxGeth => ProofType::SgxGeth,
        }
    }

    #[must_use]
    pub const fn supports_route(self, route: PipelineRoute) -> bool {
        matches!(
            (self, route),
            (
                Self::ShastaRisc0,
                PipelineRoute {
                    guest_system: GuestSystem::Risc0,
                    runner: RunnerKind::Local,
                }
            ) | (
                Self::ShastaSp1 | Self::EtnaSp1,
                PipelineRoute {
                    guest_system: GuestSystem::Sp1,
                    runner: RunnerKind::Local | RunnerKind::Network,
                }
            ) | (
                Self::ShastaNative,
                PipelineRoute {
                    guest_system: GuestSystem::Native,
                    runner: RunnerKind::Local,
                }
            ) | (
                Self::ShastaSgx | Self::EtnaSgx,
                PipelineRoute {
                    guest_system: GuestSystem::Sgx,
                    runner: RunnerKind::Remote,
                }
            ) | (
                Self::ShastaSgxGeth,
                PipelineRoute {
                    guest_system: GuestSystem::SgxGeth,
                    runner: RunnerKind::Remote,
                }
            )
        )
    }

    /// Canonicalizes route identity read from persisted state.
    #[must_use]
    pub const fn canonicalize_persisted_route(self, route: PipelineRoute) -> Option<PipelineRoute> {
        if self.supports_route(route) {
            return Some(route);
        }
        match (self, route) {
            (
                Self::ShastaSgxGeth,
                PipelineRoute {
                    guest_system: GuestSystem::Sgx,
                    runner: RunnerKind::Remote,
                },
            ) => Some(self.route()),
            _ => None,
        }
    }
}

impl fmt::Display for PipelineKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PipelineKey {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "shasta-risc0-local" => Ok(Self::ShastaRisc0),
            "shasta-sp1-local" => Ok(Self::ShastaSp1),
            "shasta-native-local" => Ok(Self::ShastaNative),
            "shasta-sgx-remote" => Ok(Self::ShastaSgx),
            "shasta-sgxgeth-remote" => Ok(Self::ShastaSgxGeth),
            "etna-sgx-remote" => Ok(Self::EtnaSgx),
            "etna-sp1-local" => Ok(Self::EtnaSp1),
            _ => Err(format!("Unknown pipeline key: {s}")),
        }
    }
}

/// Guest execution system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GuestSystem {
    #[default]
    Risc0,
    Sp1,
    Native,
    Sgx,
    SgxGeth,
}

impl GuestSystem {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Risc0 => "risc0",
            Self::Sp1 => "sp1",
            Self::Native => "native",
            Self::Sgx => "sgx",
            Self::SgxGeth => "sgxgeth",
        }
    }
}

impl fmt::Display for GuestSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GuestSystem {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "risc0" => Ok(Self::Risc0),
            "sp1" => Ok(Self::Sp1),
            "native" => Ok(Self::Native),
            "sgx" => Ok(Self::Sgx),
            "sgxgeth" => Ok(Self::SgxGeth),
            _ => Err(format!("Unknown guest_system: {s}")),
        }
    }
}

/// Prover runner implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RunnerKind {
    #[default]
    Local,
    Network,
    Remote,
}

impl RunnerKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Network => "network",
            Self::Remote => "remote",
        }
    }
}

impl fmt::Display for RunnerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RunnerKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "network" => Ok(Self::Network),
            "remote" => Ok(Self::Remote),
            _ => Err(format!("Unknown runner: {s}")),
        }
    }
}

/// Canonical route for a proving request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct PipelineRoute {
    pub guest_system: GuestSystem,
    pub runner: RunnerKind,
}

impl PipelineRoute {
    #[must_use]
    pub const fn new(guest_system: GuestSystem, runner: RunnerKind) -> Self {
        Self {
            guest_system,
            runner,
        }
    }
}

impl fmt::Display for PipelineRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.guest_system, self.runner)
    }
}

impl FromStr for PipelineRoute {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (guest_system, runner) = s
            .split_once('/')
            .ok_or_else(|| format!("Invalid route '{s}', expected <guest_system>/<runner>"))?;
        Ok(Self::new(guest_system.parse()?, runner.parse()?))
    }
}

#[cfg(test)]
mod route_tests {
    use super::{GuestSystem, PipelineKey, PipelineRoute, RunnerKind};
    use raiko2_primitives::ProofType;

    #[test]
    fn removed_risc0_network_route_is_rejected() {
        assert!("shasta-risc0-network".parse::<PipelineKey>().is_err());
        assert!(serde_json::from_str::<PipelineKey>("\"ShastaRisc0Network\"").is_err());
        let route = PipelineRoute::new(GuestSystem::Risc0, RunnerKind::Network);
        assert!(
            !PipelineKey::ALL
                .into_iter()
                .any(|key| key.supports_route(route))
        );
    }

    #[test]
    fn pipeline_key_is_the_canonical_route_owner() {
        let pipeline_key = PipelineKey::ShastaRisc0;
        let route = pipeline_key.route();

        assert!(pipeline_key.supports_route(route));
        assert_eq!(
            "shasta-risc0-local"
                .parse::<PipelineKey>()
                .expect("parse pipeline key"),
            pipeline_key
        );
    }

    #[test]
    fn superseded_boundless_route_aliases_are_rejected() {
        assert!("shasta-risc0-boundless".parse::<PipelineKey>().is_err());
        assert!("boundless".parse::<RunnerKind>().is_err());
        assert!("risc0/boundless".parse::<PipelineRoute>().is_err());
    }

    #[test]
    fn pipeline_route_parsing_ignores_case_and_requires_a_runner() {
        assert_eq!(
            "SP1/NETWORK".parse::<PipelineRoute>(),
            Ok(PipelineRoute::new(GuestSystem::Sp1, RunnerKind::Network))
        );
        assert!("invalid".parse::<PipelineRoute>().is_err());
    }

    #[test]
    fn pipeline_route_rejects_unsupported_combo() {
        let route = PipelineRoute::new(GuestSystem::Native, RunnerKind::Network);
        assert!(
            !PipelineKey::ALL
                .into_iter()
                .any(|pipeline| pipeline.supports_route(route))
        );
    }

    #[test]
    fn sp1_network_route_uses_sp1_pipeline() {
        let route = PipelineRoute::new(GuestSystem::Sp1, RunnerKind::Network);
        assert!(PipelineKey::ShastaSp1.supports_route(route));
    }

    #[test]
    fn etna_sp1_pipeline_serves_both_sp1_runners() {
        let key = PipelineKey::EtnaSp1;
        assert_eq!("etna-sp1-local".parse::<PipelineKey>(), Ok(key));
        assert_eq!(key.to_string(), "etna-sp1-local");
        assert_eq!(key.proof_type(), ProofType::Sp1);
        assert_eq!(key.route().to_string(), "sp1/local");
        assert!(key.supports_route(key.route()));
        assert!(key.supports_route("sp1/network".parse().expect("SP1 network route")));
        assert!(!key.supports_route(PipelineKey::EtnaSgx.route()));
    }

    #[test]
    fn sgx_remote_route_uses_only_sgx_pipeline() {
        let route = PipelineRoute::new(GuestSystem::Sgx, RunnerKind::Remote);
        assert!(PipelineKey::ShastaSgx.supports_route(route));
        assert!(!PipelineKey::ShastaSgxGeth.supports_route(route));
        assert_eq!(
            "shasta-sgx-remote"
                .parse::<PipelineKey>()
                .expect("parse sgx pipeline key"),
            PipelineKey::ShastaSgx
        );
        assert_eq!(
            "sgx/remote"
                .parse::<PipelineRoute>()
                .expect("parse sgx route"),
            route
        );
    }

    #[test]
    fn sgxgeth_remote_route_is_distinct_from_sgx() {
        let sgx = "sgx/remote"
            .parse::<PipelineRoute>()
            .expect("parse sgx route");
        let sgxgeth = "sgxgeth/remote"
            .parse::<PipelineRoute>()
            .expect("parse sgxgeth route");

        assert_ne!(sgxgeth, sgx);
        assert_eq!(sgxgeth.to_string(), "sgxgeth/remote");
        assert_eq!(PipelineKey::ShastaSgxGeth.route(), sgxgeth);
    }

    #[test]
    fn pipeline_key_parses_sgx_variants() {
        assert_eq!(
            "shasta-sgx-remote".parse::<PipelineKey>().expect("sgx key"),
            PipelineKey::ShastaSgx
        );
        assert_eq!(
            "shasta-sgxgeth-remote"
                .parse::<PipelineKey>()
                .expect("sgxgeth key"),
            PipelineKey::ShastaSgxGeth
        );
    }

    #[test]
    fn pipeline_key_owns_proof_type_and_route_identity() {
        let sp1_network = PipelineRoute::new(GuestSystem::Sp1, RunnerKind::Network);
        assert!(PipelineKey::ShastaSp1.supports_route(sp1_network));
        assert_eq!(PipelineKey::ShastaSp1.proof_type(), ProofType::Sp1);

        let sgx_remote = PipelineRoute::new(GuestSystem::Sgx, RunnerKind::Remote);
        assert!(PipelineKey::ShastaSgx.supports_route(sgx_remote));
        assert!(!PipelineKey::ShastaSgxGeth.supports_route(sgx_remote));
        let sgxgeth_remote = PipelineRoute::new(GuestSystem::SgxGeth, RunnerKind::Remote);
        assert!(PipelineKey::ShastaSgxGeth.supports_route(sgxgeth_remote));
        assert!(!PipelineKey::ShastaSgx.supports_route(sgxgeth_remote));
        assert_eq!(PipelineKey::ShastaSgx.proof_type(), ProofType::Sgx);
        assert_eq!(PipelineKey::ShastaSgxGeth.proof_type(), ProofType::SgxGeth);
        assert!(!PipelineKey::ShastaNative.supports_route(sp1_network));
    }

    #[test]
    fn persisted_route_compatibility_is_limited_to_legacy_sgxgeth() {
        let legacy_sgxgeth = PipelineRoute::new(GuestSystem::Sgx, RunnerKind::Remote);
        let canonical_sgxgeth = PipelineKey::ShastaSgxGeth.route();
        let sp1_network = PipelineRoute::new(GuestSystem::Sp1, RunnerKind::Network);

        assert_eq!(
            PipelineKey::ShastaSgxGeth.canonicalize_persisted_route(canonical_sgxgeth),
            Some(canonical_sgxgeth)
        );
        assert_eq!(
            PipelineKey::ShastaSp1.canonicalize_persisted_route(sp1_network),
            Some(sp1_network)
        );
        assert_eq!(
            PipelineKey::ShastaSgxGeth.canonicalize_persisted_route(legacy_sgxgeth),
            Some(canonical_sgxgeth)
        );
        assert_eq!(
            PipelineKey::ShastaSgx.canonicalize_persisted_route(canonical_sgxgeth),
            None
        );
        assert_eq!(
            PipelineKey::ShastaSgxGeth.canonicalize_persisted_route(PipelineRoute::new(
                GuestSystem::Risc0,
                RunnerKind::Local,
            )),
            None
        );
    }
}

/// Pipeline stage output wrapper for status tracking.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineStageResult<T> {
    pub stage: PipelineStage,
    pub output: T,
}

impl<T> PipelineStageResult<T> {
    pub const fn new(stage: PipelineStage, output: T) -> Self {
        Self { stage, output }
    }
}

/// Build and validate a guest input for the hardfork.
#[async_trait::async_trait]
pub trait Preflight: Send + Sync {
    type Input;
    async fn preflight<P: Provider>(
        &self,
        ctx: &ProofContext,
        provider: &P,
    ) -> RaikoResult<Self::Input>;
}

/// Validate a guest input for the hardfork.
pub trait Validation: Send + Sync {
    type Input;
    /// # Errors
    ///
    /// Returns an error if validation fails for the provided input.
    fn validate(&self, ctx: &ProofContext, input: &Self::Input) -> RaikoResult<()>;
}

/// No-op validation for tests or fast paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopValidation<I>(std::marker::PhantomData<I>);

impl<I> NoopValidation<I> {
    #[must_use]
    pub const fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<I: Send + Sync> Validation for NoopValidation<I> {
    type Input = I;

    fn validate(&self, _ctx: &ProofContext, _input: &Self::Input) -> RaikoResult<()> {
        Ok(())
    }
}

/// Pipeline-specific behavior for building inputs.
pub trait PipelineSpec: Send + Sync {
    type GuestInput: Clone + Send + Sync + 'static;
    type Preflight: Preflight<Input = Self::GuestInput>;
    type Validation: Validation<Input = Self::GuestInput>;
    type Prover: Send + Sync;
    type Backend: ProverBackend;
    type Provider: Provider;

    fn pipeline_key(&self) -> PipelineKey;
    fn prover(&self) -> &Self::Prover;
    fn backend(&self) -> &Self::Backend;
    fn provider(&self) -> &Self::Provider;
    fn preflight(&self) -> &Self::Preflight;
    fn validation(&self) -> &Self::Validation;

    #[cfg(feature = "etna-host")]
    fn etna_policy_hash(&self) -> Option<alloy_primitives::B256> {
        None
    }

    /// Public input of a range proof, for a backend that can collect a proof without new witnesses.
    #[cfg(feature = "etna-host")]
    fn etna_range_input(
        &self,
        _statement_hash: alloy_primitives::B256,
    ) -> Option<alloy_primitives::B256> {
        None
    }

    #[cfg(feature = "etna-host")]
    fn preflight_etna(
        &self,
        _request: &forks::etna::EtnaHostRequest,
    ) -> impl std::future::Future<Output = RaikoResult<Self::GuestInput>> + Send {
        async { Err(etna_pipeline_required()) }
    }

    /// Validate the exact Etna input before proof encoding.
    ///
    /// # Errors
    /// Returns an error for unsupported forks or invalid Etna input.
    #[cfg(feature = "etna-host")]
    fn validate_etna(&self, _input: &Self::GuestInput) -> RaikoResult<()> {
        Err(etna_pipeline_required())
    }
}

#[cfg(feature = "etna-host")]
fn etna_pipeline_required() -> RaikoError {
    RaikoError::InvalidRequestConfig("Etna requires an Etna pipeline".to_owned())
}

/// Prover backend abstraction for selecting guest programs.
pub trait ProverBackend: Send + Sync {
    /// # Errors
    ///
    /// Returns an error if the backend cannot provide an ELF for the requested stage.
    fn elf(&self, stage: ProofStage) -> RaikoResult<&[u8]>;

    /// # Errors
    ///
    /// Returns an error if the backend cannot provide SP1 verifying key bytes.
    fn sp1_vk(&self, _stage: ProofStage) -> RaikoResult<&[u8]> {
        Err(RaikoError::InvalidRequestConfig(
            "backend does not provide SP1 verifying key".to_string(),
        ))
    }
}

/// Native backend placeholder (no ELF).
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeBackend;

impl ProverBackend for NativeBackend {
    fn elf(&self, _stage: ProofStage) -> RaikoResult<&[u8]> {
        Err(RaikoError::InvalidRequestConfig(
            "native backend does not provide ELF".to_string(),
        ))
    }
}

/// Shared ELF selector for Shasta guest programs.
#[derive(Debug, Clone)]
pub(crate) struct ShastaElfBackend {
    proposal_elf: Arc<[u8]>,
    aggregation_elf: Arc<[u8]>,
}

impl ShastaElfBackend {
    #[must_use]
    pub(crate) const fn new(proposal_elf: Arc<[u8]>, aggregation_elf: Arc<[u8]>) -> Self {
        Self {
            proposal_elf,
            aggregation_elf,
        }
    }
}

impl ProverBackend for ShastaElfBackend {
    fn elf(&self, stage: ProofStage) -> RaikoResult<&[u8]> {
        Ok(match stage {
            ProofStage::Proposal => self.proposal_elf.as_ref(),
            ProofStage::Aggregation => self.aggregation_elf.as_ref(),
        })
    }
}

/// RISC0 backend for Shasta guest programs.
#[derive(Debug, Clone)]
pub struct Risc0ShastaBackend {
    elf_backend: ShastaElfBackend,
}

impl Risc0ShastaBackend {
    #[must_use]
    pub const fn new(proposal_elf: Arc<[u8]>, aggregation_elf: Arc<[u8]>) -> Self {
        Self {
            elf_backend: ShastaElfBackend::new(proposal_elf, aggregation_elf),
        }
    }

    pub(crate) const fn from_elf_backend(elf_backend: ShastaElfBackend) -> Self {
        Self { elf_backend }
    }
}

impl ProverBackend for Risc0ShastaBackend {
    fn elf(&self, stage: ProofStage) -> RaikoResult<&[u8]> {
        self.elf_backend.elf(stage)
    }
}

/// SP1 backend for Shasta guest programs.
#[derive(Debug, Clone)]
pub struct Sp1ShastaBackend {
    elf_backend: ShastaElfBackend,
    proposal_vk: Arc<[u8]>,
    aggregation_vk: Arc<[u8]>,
}

impl Sp1ShastaBackend {
    #[must_use]
    pub const fn new(
        proposal_elf: Arc<[u8]>,
        aggregation_elf: Arc<[u8]>,
        proposal_vk: Arc<[u8]>,
        aggregation_vk: Arc<[u8]>,
    ) -> Self {
        Self {
            elf_backend: ShastaElfBackend::new(proposal_elf, aggregation_elf),
            proposal_vk,
            aggregation_vk,
        }
    }
}

impl ProverBackend for Sp1ShastaBackend {
    fn elf(&self, stage: ProofStage) -> RaikoResult<&[u8]> {
        self.elf_backend.elf(stage)
    }

    fn sp1_vk(&self, stage: ProofStage) -> RaikoResult<&[u8]> {
        Ok(match stage {
            ProofStage::Proposal => self.proposal_vk.as_ref(),
            ProofStage::Aggregation => self.aggregation_vk.as_ref(),
        })
    }
}
