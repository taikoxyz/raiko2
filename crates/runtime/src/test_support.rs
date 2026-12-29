//! Test-only exports of the same storage interfaces used in production, and shared setup steps.

pub use crate::artifact_store::{
    MemoryProofArtifactStore, ProofObjectStore, RuntimeStateObject, RuntimeStateStore,
    RuntimeStateWriteResult, RuntimeStore, RuntimeStoreScope, StartupCleanupReport,
    StartupCleanupScope,
};
pub use crate::{
    ExactDeleteResult, ProofArtifactDeleteResult, ProofArtifactDescriptor, ProofArtifactKey,
    ProofArtifactObject, ProofArtifactPutResult,
};

use crate::{ProofArtifactRegistration, RuntimeManager};
use anyhow::{Context, Result};
use raiko2_pipeline::{PipelineKey, PipelineRoute};

/// Removes one task through terminal retention. A task that still runs is cancelled first.
pub async fn remove_task(runtime: &RuntimeManager, task_id: &str) -> Result<()> {
    let mut task = runtime
        .get_task(task_id)
        .await?
        .with_context(|| format!("missing test runtime task {task_id}"))?;
    if !task.runner_status.is_terminal() {
        runtime
            .cancel_task_if_current(&task.lifetime(), None)
            .await?;
        task = runtime
            .get_task(task_id)
            .await?
            .with_context(|| format!("missing cancelled runtime task {task_id}"))?;
    }
    let prepared = runtime
        .prepare_terminal_task_retention_batch(&[task])
        .await?;
    let finalized = runtime
        .finalize_terminal_task_retention_batch(&prepared.retired_tasks, &[], &[])
        .await?;
    anyhow::ensure!(
        finalized.removed_tasks.len() == 1,
        "test runtime task {task_id} was not removed"
    );
    Ok(())
}

/// Publishes proof bytes and returns the registration that describes the stored object. The caller
/// registers it, so a test can act between the two steps.
pub async fn publish_proof(
    runtime: &RuntimeManager,
    network_pair: &str,
    pipeline_key: PipelineKey,
    route: PipelineRoute,
    proof_ref: &str,
    bytes: &[u8],
) -> Result<ProofArtifactRegistration> {
    let publication = runtime
        .publish_proof_artifact_bytes(network_pair, pipeline_key, route, proof_ref, bytes)
        .await?;
    let object = publication.try_object().context("published proof object")?;
    Ok(ProofArtifactRegistration {
        network_pair: network_pair.into(),
        proof_ref: proof_ref.into(),
        pipeline_key,
        route,
        proof_uri: object.proof_uri.clone(),
        content_hash: object.content_hash.clone(),
        generation: object.generation,
    })
}
