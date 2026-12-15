use super::{PairPipelineRegistration, RuntimeObserver, setup};
use crate::config::{EtnaProverConfig, ResolvedNetworkPair, RpcConfig};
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
    etna::{EtnaCometProvider, EtnaL1Provider},
};
use raiko2_queue::MemoryStore;
use std::{sync::Arc, time::Duration};

fn build_spec(
    rpc: &RpcConfig,
    pair: &ResolvedNetworkPair,
    config: &EtnaProverConfig,
) -> Result<EtnaSpec> {
    let rpc = rpc.provider_client_config();
    let timeout = Duration::from_millis(rpc.timeout_ms);
    let response_bytes = config.max_rpc_response_bytes;
    Ok(EtnaSpec {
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
        policy: config.policy(),
        verifier: config.sgx_verifier,
        l1_genesis_hash: config.l1_genesis_hash,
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
    })
}

pub(super) fn build_engine(
    registration: &PairPipelineRegistration<'_>,
    config: &EtnaProverConfig,
) -> Result<Engine<EtnaSpec>> {
    let pair = registration.pair;
    let spec = build_spec(&registration.config.rpc, pair, config)?;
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
    use crate::config::{ETNA_L1_NETWORK, ETNA_NETWORK};
    use raiko2_pipeline::PipelineSpec;
    use serde_json::json;

    #[test]
    fn etna_worker_uses_configured_genesis() -> Result<()> {
        let rpc: RpcConfig = serde_json::from_value(json!({
            "pairs": [{
                "network": ETNA_NETWORK,
                "l1_network": ETNA_L1_NETWORK,
                "l1_rpc": "http://127.0.0.1:12345",
                "l2_rpc": "http://127.0.0.1:12346"
            }]
        }))?;
        let pair = rpc.resolve_pair(ETNA_NETWORK, ETNA_L1_NETWORK)?;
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

        let spec = build_spec(&rpc, &pair, &config)?;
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
