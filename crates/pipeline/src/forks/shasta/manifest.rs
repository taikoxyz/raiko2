#[cfg(test)]
use super::UNKNOWN_L2_CHAIN_SPEC_NAME;
use super::host_l2_chain_spec_from_context;
use raiko2_primitives::{ProofContext, ProofType, RaikoError, RaikoResult};
use raiko2_protocol::{BlobProofType, ManifestChainSpec};
use raiko2_protocol_shasta::{TaikoManifest, TaikoProverData, shasta::ShastaEventData};
use reth_ethereum_primitives::Block;
use tracing::info;

/// Shasta manifest builder.
pub(super) struct ShastaManifestBuilder;

impl ShastaManifestBuilder {
    pub(super) fn parse_prover_data(ctx: &ProofContext) -> RaikoResult<TaikoProverData> {
        let prover_address = ctx
            .request
            .prover
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|err| {
                RaikoError::InvalidRequestConfig(format!("invalid prover address: {err}"))
            })?
            .unwrap_or_default();

        let graffiti = ctx
            .request
            .graffiti
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|err| RaikoError::InvalidRequestConfig(format!("invalid graffiti: {err}")))?
            .unwrap_or_default();

        let checkpoint = ctx.request.shasta.and_then(|shasta| shasta.checkpoint);
        let checkpoint = checkpoint
            .map(|checkpoint| {
                let block_number = checkpoint.block_number.try_into().map_err(|_| {
                    RaikoError::InvalidRequestConfig(
                        "checkpoint.block_number does not fit in uint48".to_string(),
                    )
                })?;
                Ok::<_, RaikoError>(raiko2_protocol_shasta::shasta::Checkpoint {
                    blockNumber: block_number,
                    blockHash: checkpoint.block_hash,
                    stateRoot: checkpoint.state_root,
                })
            })
            .transpose()?;

        Ok(TaikoProverData {
            actual_prover: prover_address,
            designated_prover: None,
            graffiti,
            parent_transition_hash: None,
            checkpoint,
            last_anchor_block_number: ctx
                .request
                .shasta
                .map(|shasta| shasta.last_anchor_block_number),
        })
    }

    fn build_chain_spec(ctx: &ProofContext) -> RaikoResult<ManifestChainSpec> {
        let chain_spec = host_l2_chain_spec_from_context(ctx)?;
        Ok(ManifestChainSpec {
            name: chain_spec.name,
            chain_id: chain_spec.chain_id,
            is_taiko: chain_spec.is_taiko,
        })
    }

    pub(super) fn resolve_blob_proof_type(ctx: &ProofContext) -> RaikoResult<BlobProofType> {
        let hint = ctx
            .request
            .blob_proof_type
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|err| {
                RaikoError::InvalidRequestConfig(format!("invalid blob_proof_type: {err}"))
            })?;

        Ok(match ctx.request.proof_type {
            ProofType::Native | ProofType::Sgx | ProofType::SgxGeth => hint.unwrap_or_default(),
            ProofType::Sp1 | ProofType::Risc0 => BlobProofType::ProofOfEquivalence,
        })
    }

    /// Build the manifest for a resolved proposal event. Preflight adds L1 headers and data sources.
    ///
    /// # Errors
    ///
    /// Returns an error if a request field is invalid.
    pub(super) fn taiko_manifest(
        ctx: &ProofContext,
        blocks: &[Block],
        proposal_event: ShastaEventData,
    ) -> RaikoResult<TaikoManifest> {
        info!(
            "Creating Taiko manifest for proposal {} with {} blocks",
            ctx.request.proposal_id,
            blocks.len()
        );

        let prover_data = Self::parse_prover_data(ctx)?;
        let chain_spec = Self::build_chain_spec(ctx)?;
        let blob_proof_type = Self::resolve_blob_proof_type(ctx)?;

        Ok(TaikoManifest {
            proposal_id: ctx.request.proposal_id,
            proposal_event,
            chain_spec,
            prover_data,
            blob_proof_type,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::B256;
    use raiko2_primitives::{
        ProofRequest, ProofType, ProverConfig, ShastaCheckpoint, SupportedChainSpecs,
    };

    fn context_with_request(request: ProofRequest) -> ProofContext {
        ProofContext::new(request, ProverConfig::default())
    }

    #[test]
    fn manifest_chain_spec_uses_resolved_l2_overlay() {
        let mut ctx = context_with_request(ProofRequest {
            l2_chain_id: 167_001,
            ..Default::default()
        });
        let mut spec = SupportedChainSpecs::default()
            .get_chain_spec("taiko_dev")
            .expect("known devnet chain spec");
        spec.name = "taiko_dev_override".to_string();
        spec.is_taiko = false;
        ctx.preflight.resolved_l2_chain_spec = Some(spec);

        let manifest = ShastaManifestBuilder::taiko_manifest(&ctx, &[], ShastaEventData::default())
            .expect("manifest");

        assert_eq!(manifest.chain_spec.name, "taiko_dev_override");
        assert_eq!(manifest.chain_spec.chain_id, 167_001);
        assert!(!manifest.chain_spec.is_taiko);
    }

    #[test]
    fn manifest_chain_spec_preserves_unknown_chain_fallback() {
        let ctx = context_with_request(ProofRequest {
            l2_chain_id: 999_999,
            ..Default::default()
        });

        let manifest = ShastaManifestBuilder::taiko_manifest(&ctx, &[], ShastaEventData::default())
            .expect("manifest");

        assert_eq!(manifest.chain_spec.name, UNKNOWN_L2_CHAIN_SPEC_NAME);
        assert_eq!(manifest.chain_spec.chain_id, 999_999);
        assert!(manifest.chain_spec.is_taiko);
    }

    #[test]
    fn parse_prover_data_rejects_invalid_prover_address() {
        let ctx = context_with_request(ProofRequest {
            proof_type: ProofType::Native,
            prover: Some("not-an-address".to_string()),
            ..Default::default()
        });

        let err = ShastaManifestBuilder::parse_prover_data(&ctx).expect_err("reject");

        assert!(err.to_string().contains("invalid prover address"));
    }

    #[test]
    fn parse_prover_data_rejects_invalid_graffiti() {
        let ctx = context_with_request(ProofRequest {
            proof_type: ProofType::Native,
            graffiti: Some("not-a-b256".to_string()),
            ..Default::default()
        });

        let err = ShastaManifestBuilder::parse_prover_data(&ctx).expect_err("reject");

        assert!(err.to_string().contains("invalid graffiti"));
    }

    #[test]
    fn parse_prover_data_rejects_checkpoint_block_number_overflow() {
        let ctx = context_with_request(ProofRequest {
            proof_type: ProofType::Native,
            shasta: Some(raiko2_primitives::ShastaRequest {
                l1_inclusion_block_number: 1,
                last_anchor_block_number: 0,
                checkpoint: Some(ShastaCheckpoint {
                    block_number: u64::MAX,
                    block_hash: B256::default(),
                    state_root: B256::default(),
                }),
            }),
            ..Default::default()
        });

        let err = ShastaManifestBuilder::parse_prover_data(&ctx).expect_err("reject");

        assert!(err.to_string().contains("does not fit in uint48"));
    }
}
