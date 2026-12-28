use raiko2_pipeline::{GuestSystem, PipelineKey, PipelineRoute, RunnerKind};
use raiko2_primitives::ProofType;

use super::super::errors::ApiError;
use crate::server::state::AppState;

#[derive(Debug, Clone, Copy)]
pub(super) struct CanonicalProofRoute {
    pub(super) route: PipelineRoute,
    pipeline_key: PipelineKey,
}

impl CanonicalProofRoute {
    pub(super) const fn new(route: PipelineRoute, pipeline_key: PipelineKey) -> Self {
        Self {
            route,
            pipeline_key,
        }
    }

    pub(super) const fn pipeline_key(self) -> PipelineKey {
        self.pipeline_key
    }

    pub(super) const fn proof_type(self) -> ProofType {
        self.pipeline_key.proof_type()
    }
}

pub(super) fn route_for_proof_type(
    state: &AppState,
    proof_type: ProofType,
) -> Result<CanonicalProofRoute, ApiError> {
    let runner = state.config.prover.runner(proof_type).ok_or_else(|| {
        ApiError::bad_request(format!("proof_type={proof_type} is not supported"))
    })?;

    let (guest_system, pipeline_key) = match (proof_type, runner) {
        (ProofType::Risc0, RunnerKind::Local) => (GuestSystem::Risc0, PipelineKey::ShastaRisc0),
        (ProofType::Sp1, RunnerKind::Local | RunnerKind::Network) => {
            (GuestSystem::Sp1, PipelineKey::ShastaSp1)
        }
        (ProofType::Native, RunnerKind::Local) => (GuestSystem::Native, PipelineKey::ShastaNative),
        (ProofType::Sgx, RunnerKind::Remote) => (GuestSystem::Sgx, PipelineKey::ShastaSgx),
        (ProofType::SgxGeth, RunnerKind::Remote) => {
            (GuestSystem::SgxGeth, PipelineKey::ShastaSgxGeth)
        }
        _ => {
            return Err(ApiError::internal(format!(
                "configured prover route {proof_type}/{runner} is invalid"
            )));
        }
    };
    let route = PipelineRoute::new(guest_system, runner);
    Ok(CanonicalProofRoute::new(route, pipeline_key))
}

#[cfg(test)]
mod tests {
    use super::{ProofType, route_for_proof_type};
    use crate::config::Config;
    use crate::server::state::{AppState, StaticPipelineFactory};
    use axum::http::StatusCode;
    use raiko2_pipeline::{GuestSystem, PipelineKey, PipelineRoute, RunnerKind};
    use raiko2_prover::sp1_config::ProverMode as Sp1ProverMode;
    use raiko2_runtime::RuntimeManager;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_state_with_config(config: Config) -> AppState {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let config = Arc::new(config);
        AppState::from_parts(
            config,
            Arc::new(StaticPipelineFactory::default()),
            Arc::new(
                RuntimeManager::new(
                    std::env::temp_dir().join(format!("raiko2-proof-route-tests-{nanos}")),
                )
                .expect("runtime manager"),
            ),
        )
    }

    fn config_with_routes(routes: &str) -> Config {
        let mut config = Config::default();
        config
            .prover
            .apply_routes_override(&routes.parse().expect("valid prover routes"));
        config
    }

    fn assert_unsupported(error: super::ApiError, proof_type: ProofType) {
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.message,
            format!("proof_type={proof_type} is not supported")
        );
    }

    #[test]
    fn risc0_route_does_not_enable_sp1() {
        let state = test_state_with_config(config_with_routes("risc0/local"));

        let risc0 = route_for_proof_type(&state, ProofType::Risc0).expect("configured RISC0 route");
        assert_eq!(risc0.route, PipelineKey::ShastaRisc0.route());
        assert_eq!(risc0.pipeline_key(), PipelineKey::ShastaRisc0);

        let error = route_for_proof_type(&state, ProofType::Sp1);
        assert_unsupported(error.expect_err("SP1 must remain disabled"), ProofType::Sp1);
    }

    #[test]
    fn sp1_route_does_not_enable_risc0() {
        let mut config = config_with_routes("sp1/local");
        config.prover.sp1.prover = Sp1ProverMode::Local;
        let state = test_state_with_config(config);

        let sp1 = route_for_proof_type(&state, ProofType::Sp1).expect("configured SP1 route");
        assert_eq!(sp1.route, PipelineKey::ShastaSp1.route());
        assert_eq!(sp1.pipeline_key(), PipelineKey::ShastaSp1);

        let error = route_for_proof_type(&state, ProofType::Risc0);
        assert_unsupported(
            error.expect_err("RISC0 must remain disabled"),
            ProofType::Risc0,
        );
    }

    #[test]
    fn sgxgeth_request_uses_distinct_public_route() {
        let state = test_state_with_config(config_with_routes("sgxgeth/remote"));

        let selection =
            route_for_proof_type(&state, ProofType::SgxGeth).expect("configured SGXGETH route");

        assert_eq!(selection.route.to_string(), "sgxgeth/remote");
        assert_ne!(
            selection.route,
            "sgx/remote"
                .parse::<PipelineRoute>()
                .expect("parse sgx route")
        );
        assert_eq!(selection.pipeline_key(), PipelineKey::ShastaSgxGeth);
    }

    #[test]
    fn all_production_routes_resolve_independently_on_one_host() {
        let mut config =
            config_with_routes("risc0/local,sp1/network,native/local,sgx/remote,sgxgeth/remote");
        config.prover.sp1.prover = Sp1ProverMode::Network;
        let state = test_state_with_config(config);

        for (proof_type, expected_route, expected_pipeline) in [
            (
                ProofType::Risc0,
                PipelineRoute::new(GuestSystem::Risc0, RunnerKind::Local),
                PipelineKey::ShastaRisc0,
            ),
            (
                ProofType::Sp1,
                PipelineRoute::new(GuestSystem::Sp1, RunnerKind::Network),
                PipelineKey::ShastaSp1,
            ),
            (
                ProofType::Native,
                PipelineRoute::new(GuestSystem::Native, RunnerKind::Local),
                PipelineKey::ShastaNative,
            ),
            (
                ProofType::Sgx,
                PipelineRoute::new(GuestSystem::Sgx, RunnerKind::Remote),
                PipelineKey::ShastaSgx,
            ),
            (
                ProofType::SgxGeth,
                PipelineRoute::new(GuestSystem::SgxGeth, RunnerKind::Remote),
                PipelineKey::ShastaSgxGeth,
            ),
        ] {
            let selection = route_for_proof_type(&state, proof_type)
                .unwrap_or_else(|error| panic!("failed to route {proof_type:?}: {error:?}"));

            assert_eq!(selection.route, expected_route);
            assert_eq!(selection.pipeline_key(), expected_pipeline);
            assert_eq!(selection.proof_type(), expected_pipeline.proof_type());
        }
    }
}
