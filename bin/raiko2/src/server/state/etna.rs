use super::{PairPipelineRegistration, RuntimeObserver, setup};
use crate::config::{EtnaProverConfig, ResolvedNetworkPair, RpcConfig};
use anyhow::{Context, Result};
use raiko2_engine::Engine;
use raiko2_pipeline::PipelineKey;
use raiko2_primitives::ProofType;
use raiko2_prover::{
    etna::{EtnaProver, EtnaSpec},
    gaiko2::Gaiko2Prover,
};
use raiko2_provider::{
    NetworkProvider,
    etna::{EtnaCometProvider, EtnaL1Provider},
};
use raiko2_queue::MemoryStore;
use std::{sync::Arc, time::Duration};

fn build_spec(
    rpc: &RpcConfig,
    pair: &ResolvedNetworkPair,
    config: &EtnaProverConfig,
    client: Gaiko2Prover,
) -> Result<EtnaSpec> {
    let rpc = &rpc.client;
    let timeout = Duration::from_millis(rpc.timeout_ms);
    let response_bytes = config.max_rpc_response_bytes;
    Ok(EtnaSpec {
        l2: NetworkProvider::new_etna_pair_with_witness_rpc(
            &pair.l1_rpc,
            &pair.l2_rpc,
            &pair.l2_witness_rpc,
            rpc,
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
        policy: config.policy(),
        verifier: config.sgx_verifier,
        l1_genesis_hash: config.l1_genesis_hash(),
        prepare_timeout: Duration::from_millis(config.prepare_timeout_ms),
        prover: EtnaProver::Sgx {
            client,
            max_blocks: config.max_blocks,
        },
    })
}

pub(super) fn build_engine(
    registration: &PairPipelineRegistration<'_>,
    config: &EtnaProverConfig,
) -> Result<Engine<EtnaSpec>> {
    let pair = registration.pair;
    let client = registration
        .remote_clients
        .get(&PipelineKey::EtnaSgx)
        .context("missing Etna SGX client")?
        .clone();
    let spec = build_spec(&registration.config.rpc, pair, config, client)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use raiko2_pipeline::PipelineSpec;
    use serde_json::json;

    #[test]
    fn etna_worker_uses_configured_genesis() -> Result<()> {
        let rpc: RpcConfig = serde_json::from_value(json!({
            "pairs": [{
                "network": "taiko_dev",
                "l1_network": "taiko_dev_l1",
                "l1_rpc": "http://127.0.0.1:12345",
                "l2_rpc": "http://127.0.0.1:12346"
            }]
        }))?;
        let pair = rpc.resolve_pair("taiko_dev", "taiko_dev_l1")?;
        let genesis = alloy_primitives::B256::repeat_byte(0xab);
        let config: EtnaProverConfig = serde_json::from_value(json!({
            "l1_genesis_hash": genesis,
            "inbox": "0x2222222222222222222222222222222222222222",
            "staking": "0x3333333333333333333333333333333333333333",
            "unsettled_limit": 3600,
            "sgx_verifier": "0x4444444444444444444444444444444444444444",
            "sgx_url": "http://127.0.0.1:12347",
            "comet_rpc": "http://127.0.0.1:12348"
        }))?;

        let client = Gaiko2Prover::new_for_proof_type(
            &setup::remote_sgx_prover_config(
                config.sgx_url.to_string(),
                config.sgx_timeout_ms,
                config.sgx_tls.clone(),
            ),
            ProofType::Sgx,
        )?;
        let spec = build_spec(&rpc, &pair, &config, client)?;
        assert_eq!(spec.l1_genesis_hash, genesis);
        assert_eq!(
            spec.etna_policy_hash(),
            Some(EtnaSpec::policy_hash(
                &config.policy(),
                config.sgx_verifier,
                genesis
            ))
        );
        Ok(())
    }
}
