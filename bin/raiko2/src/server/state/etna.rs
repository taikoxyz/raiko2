use super::{PairPipelineRegistration, RuntimeObserver, setup};
use crate::config::EtnaProverConfig;
use anyhow::Result;
use raiko2_engine::Engine;
use raiko2_pipeline::PipelineKey;
use raiko2_primitives::ProofType;
use raiko2_prover::{
    etna::{EtnaProver, EtnaSpec},
    gaiko2::{Gaiko2Config, Gaiko2Prover},
};
use raiko2_provider::{
    NetworkProvider,
    etna::{EtnaCometProvider, EtnaL1Provider, history::BeaconHistoryProvider},
};
use raiko2_queue::MemoryStore;
use std::{sync::Arc, time::Duration};

pub(super) fn build_engine(
    registration: &PairPipelineRegistration<'_>,
    config: &EtnaProverConfig,
) -> Result<Engine<EtnaSpec>> {
    let pair = registration.pair;
    let rpc = registration.config.rpc.provider_client_config();
    let timeout = Duration::from_millis(rpc.timeout_ms);
    let response_bytes = config.max_rpc_response_bytes;
    let spec = EtnaSpec {
        l2: NetworkProvider::new_etna_pair_with_witness_rpc(
            &pair.l1_rpc,
            &pair.l2_rpc,
            &pair.l2_witness_rpc,
            &rpc,
            response_bytes,
        )?,
        comet: Box::new(EtnaCometProvider::new(
            config.comet_rpc.clone(),
            timeout,
            response_bytes,
        )?),
        l1: Box::new(EtnaL1Provider::new(
            pair.l1_rpc.parse()?,
            timeout,
            response_bytes,
            config.max_fallback_log_blocks,
        )?),
        history: Box::new(BeaconHistoryProvider::new(
            config.beacon_rpc.clone(),
            timeout,
            response_bytes,
        )?),
        policy: config.policy(),
        verifier: config.sgx_verifier,
        l1_genesis_hash: EtnaProverConfig::L1_GENESIS,
        prepare_timeout: Duration::from_millis(config.prepare_timeout_ms),
        prover: EtnaProver {
            client: Gaiko2Prover::new_for_proof_type(
                &Gaiko2Config {
                    base_url: config.sgx_url.to_string(),
                    timeout_ms: config.sgx_timeout_ms,
                },
                ProofType::Sgx,
            )?,
            max_blocks: config.max_blocks,
        },
    };
    let context = setup::build_context(registration.config, pair, ProofType::Sgx)?;
    let scheduler = registration.scheduler_config.clone();
    Ok(Engine::with_store_scheduler_config_and_observer(
        spec,
        context,
        MemoryStore::with_lease(scheduler.lease_duration),
        scheduler,
        Some(Arc::new(RuntimeObserver::new(
            Arc::clone(&registration.runtime),
            pair.key.clone(),
            PipelineKey::EtnaSgx.route(),
        ))),
    ))
}
