//! Host collection of execution resources for a caller-selected Etna range.

use alloy_consensus::Header;
use alloy_primitives::U256;
use raiko2_primitives::{ExecutionWitness, RaikoError, RaikoResult, WitnessHeader};
use raiko2_protocol_etna::input::LandStatementInput;
use raiko2_provider::{Provider, StorageProofTargets};
use reth_ethereum_primitives::Block;

const UINT48_MAX: u64 = (1 << 48) - 1;
const BLOCK_HASH_HISTORY: u16 = 256;

/// Resources for the exact Etna execution range in statement order.
#[derive(Debug)]
pub struct EtnaExecutionResources {
    /// Execution header at the excluded origin.
    pub parent_header: Header,
    /// Covered execution blocks in ascending height order.
    pub blocks: Vec<Block>,
    /// Flat execution witness per covered block.
    pub witnesses: Vec<ExecutionWitness>,
    /// Full ancestor window per covered block, oldest first.
    pub ancestor_headers: Vec<Vec<WitnessHeader>>,
}

/// Collects the execution resources for a caller-selected Etna range.
///
/// Each storage target row corresponds to the same covered execution height as its witness.
/// The provider reads those storage proofs at the corresponding parent height. Witnesses
/// carry the merged state nodes, codes and keys, with ancestry supplied separately. The
/// strict Etna replay path establishes the validity and sufficiency of the execution data.
///
/// # Errors
/// Returns an error for invalid height ranges, budgets or target counts, provider failures,
/// header count, order or identity mismatches, and incomplete or unresolved witness batches.
pub async fn collect_etna_execution_resources(
    provider: &dyn Provider,
    statement: &LandStatementInput,
    storage_targets: &StorageProofTargets,
    max_blocks: usize,
) -> RaikoResult<EtnaExecutionResources> {
    let parent = statement.input.parent_height;
    let last = statement.input.last_height;
    if parent >= last || last > U256::from(UINT48_MAX) {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna execution height range must be nonempty and fit uint48".to_owned(),
        ));
    }
    let count = last - parent;
    let block_count = usize::try_from(count)
        .ok()
        .filter(|&count| count <= max_blocks)
        .ok_or_else(|| {
            RaikoError::InvalidRequestConfig(format!(
                "Etna execution range contains {count} blocks, exceeding block budget {max_blocks}"
            ))
        })?;
    if storage_targets.len() != block_count {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "Etna execution storage target count {} differs from covered block count {block_count}",
            storage_targets.len()
        )));
    }

    let first_execution_height = parent.to::<u64>() + 1;
    let first_ancestor = first_execution_height.saturating_sub(u64::from(BLOCK_HASH_HISTORY));
    let heights = (first_ancestor..=last.to::<u64>()).collect::<Vec<_>>();
    let covered_start = heights.len() - block_count;
    let execution_heights = &heights[covered_start..];
    let mut blocks = provider.batch_blocks(&heights).await?;
    let headers = validate_header_window(&heights, &blocks)?;

    let origin = &headers[covered_start - 1];
    if origin.hash != statement.parent_hash {
        return Err(RaikoError::Preflight(format!(
            "Etna origin execution hash mismatch at height {parent}"
        )));
    }
    if headers[headers.len() - 1].hash != statement.input.last_block_hash {
        return Err(RaikoError::Preflight(format!(
            "Etna terminal execution hash mismatch at height {last}"
        )));
    }
    if blocks[blocks.len() - 1].header.state_root != statement.input.last_state_root {
        return Err(RaikoError::Preflight(format!(
            "Etna terminal state root mismatch at height {last}"
        )));
    }

    let mut witnesses = provider.batch_witnesses(execution_heights).await?;
    require_batch_len("witness", witnesses.len(), block_count)?;
    for (witness, height) in witnesses.iter().zip(execution_heights) {
        if !witness.state_indices.is_empty() {
            return Err(RaikoError::Preflight(format!(
                "Etna execution witness at height {height} contains unresolved shared state indices"
            )));
        }
    }
    // The provider takes execution heights and derives the parent height internally.
    let proof_nodes = provider
        .batch_storage_proof_witnesses(execution_heights, storage_targets)
        .await?;
    require_batch_len("storage proof", proof_nodes.len(), block_count)?;
    for (witness, nodes) in witnesses.iter_mut().zip(proof_nodes) {
        let mut state = std::mem::take(&mut witness.state);
        state.extend(nodes);
        witness.state = ExecutionWitness::canonicalize_state_nodes(state);
        witness.headers.clear();
    }

    let ancestor_headers = (covered_start..headers.len())
        .map(|index| headers[index.saturating_sub(usize::from(BLOCK_HASH_HISTORY))..index].to_vec())
        .collect();
    Ok(EtnaExecutionResources {
        parent_header: blocks[covered_start - 1].header.clone(),
        blocks: blocks.split_off(covered_start),
        witnesses,
        ancestor_headers,
    })
}

fn require_batch_len(kind: &str, actual: usize, expected: usize) -> RaikoResult<()> {
    if actual != expected {
        return Err(RaikoError::Preflight(format!(
            "Etna execution {kind} batch length {actual} differs from requested count {expected}"
        )));
    }
    Ok(())
}

fn validate_header_window(heights: &[u64], blocks: &[Block]) -> RaikoResult<Vec<WitnessHeader>> {
    require_batch_len("block", blocks.len(), heights.len())?;
    let mut headers: Vec<WitnessHeader> = Vec::with_capacity(blocks.len());
    for (&height, block) in heights.iter().zip(blocks) {
        if block.header.number != height {
            return Err(RaikoError::Preflight(format!(
                "Etna execution block number mismatch: requested {height}, received {}",
                block.header.number
            )));
        }
        if let Some(parent) = headers.last()
            && parent.hash != block.header.parent_hash
        {
            return Err(RaikoError::Preflight(format!(
                "Etna execution parent hash mismatch at height {height}"
            )));
        }
        headers.push(WitnessHeader::from_header(block.header.clone()));
    }
    Ok(headers)
}

#[cfg(test)]
mod tests;
