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

use crate::RuntimeManager;
use anyhow::{Context, Result};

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
