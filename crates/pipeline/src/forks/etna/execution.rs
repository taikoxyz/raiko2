//! Host collection of execution resources for a caller-selected Etna range.

use alloy_consensus::Header;
use alloy_primitives::U256;
use alloy_rlp::Encodable;
use raiko2_primitives::{
    ExecutionWitness, RaikoError, RaikoResult, WitnessHeader, WitnessStateNode,
};
use raiko2_protocol_etna::input::LandStatementInput;
use raiko2_provider::{Provider, StorageProofTargets};
use reth_ethereum_primitives::Block;

const UINT48_MAX: u64 = (1 << 48) - 1;
const BLOCK_HASH_HISTORY: u16 = 256;

const METERED_BLOCK_BATCH: usize = 32;
const METERED_WITNESS_BATCH: usize = 8;

pub(super) struct ResourceBudget(usize);

impl ResourceBudget {
    #[cfg(feature = "etna-host")]
    pub(super) const fn new(max_bytes: usize) -> Self {
        Self(max_bytes)
    }

    pub(super) fn charge(&mut self, bytes: usize, context: &str) -> RaikoResult<()> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(|| {
            RaikoError::Preflight(format!(
                "Etna {context} exceeds aggregate resource byte limit"
            ))
        })?;
        Ok(())
    }

    pub(super) fn charge_witness(&mut self, witness: &ExecutionWitness) -> RaikoResult<()> {
        self.charge_nodes(&witness.state)?;
        for bytes in witness.codes.iter().chain(&witness.keys) {
            self.charge(bytes.len(), "witness codes or keys")?;
        }
        Ok(())
    }

    fn charge_nodes(&mut self, nodes: &[WitnessStateNode]) -> RaikoResult<()> {
        for node in nodes {
            self.charge(node.bytes().len(), "witness state nodes")?;
            self.charge(32, "witness node hashes")?;
        }
        Ok(())
    }
}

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
    collect_execution(provider, statement, storage_targets, max_blocks, None).await
}

pub(super) async fn collect_execution(
    provider: &dyn Provider,
    statement: &LandStatementInput,
    storage_targets: &StorageProofTargets,
    max_blocks: usize,
    mut budget: Option<&mut ResourceBudget>,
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
    let ancestor_heights = &heights[..covered_start];
    let ancestors =
        collect_ancestor_headers(provider, ancestor_heights, budget.as_deref_mut()).await?;
    let blocks = collect_blocks(provider, execution_heights, budget.as_deref_mut()).await?;
    let headers = validate_header_window(
        &heights,
        ancestors
            .iter()
            .chain(blocks.iter().map(|block| &block.header)),
    )?;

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

    let mut ancestor_headers = Vec::with_capacity(block_count);
    for index in covered_start..headers.len() {
        let window = &headers[index.saturating_sub(usize::from(BLOCK_HASH_HISTORY))..index];
        if let Some(budget) = budget.as_deref_mut() {
            for header in window {
                if let Some(header) = header.full_header() {
                    budget.charge(header.length(), "ancestor header window")?;
                }
            }
        }
        ancestor_headers.push(window.to_vec());
    }
    let witnesses = collect_witnesses(provider, execution_heights, storage_targets, budget).await?;
    Ok(EtnaExecutionResources {
        parent_header: ancestors[covered_start - 1].clone(),
        blocks,
        witnesses,
        ancestor_headers,
    })
}

async fn collect_ancestor_headers(
    provider: &dyn Provider,
    heights: &[u64],
    mut budget: Option<&mut ResourceBudget>,
) -> RaikoResult<Vec<Header>> {
    let batch_size = if budget.is_some() {
        METERED_BLOCK_BATCH
    } else {
        heights.len()
    };
    let mut headers = Vec::with_capacity(batch_size.min(heights.len()));
    for chunk in heights.chunks(batch_size) {
        let mut received = provider.batch_l2_headers(chunk).await?;
        require_batch_len("header", received.len(), chunk.len())?;
        if let Some(budget) = budget.as_deref_mut() {
            for header in &received {
                budget.charge(header.length(), "execution header")?;
            }
        }
        headers.append(&mut received);
    }
    Ok(headers)
}

async fn collect_blocks(
    provider: &dyn Provider,
    heights: &[u64],
    mut budget: Option<&mut ResourceBudget>,
) -> RaikoResult<Vec<Block>> {
    let batch_size = if budget.is_some() {
        METERED_BLOCK_BATCH
    } else {
        heights.len()
    };
    let mut blocks = Vec::with_capacity(batch_size.min(heights.len()));
    for chunk in heights.chunks(batch_size) {
        let mut received = provider.batch_blocks(chunk).await?;
        require_batch_len("block", received.len(), chunk.len())?;
        if let Some(budget) = budget.as_deref_mut() {
            for block in &received {
                budget.charge(block.header.length(), "execution header")?;
                budget.charge(block.body.length(), "execution block body")?;
            }
        }
        blocks.append(&mut received);
    }
    Ok(blocks)
}

async fn collect_witnesses(
    provider: &dyn Provider,
    execution_heights: &[u64],
    storage_targets: &StorageProofTargets,
    mut budget: Option<&mut ResourceBudget>,
) -> RaikoResult<Vec<ExecutionWitness>> {
    let count = execution_heights.len();
    let witness_batch = if budget.is_some() {
        METERED_WITNESS_BATCH
    } else {
        count
    };
    let mut witnesses = Vec::with_capacity(count);
    for (index, heights) in execution_heights.chunks(witness_batch).enumerate() {
        let start = index * witness_batch;
        let end = start + heights.len();
        let mut chunk = provider.batch_witnesses(heights).await?;
        require_batch_len("witness", chunk.len(), heights.len())?;
        for (witness, height) in chunk.iter().zip(heights) {
            if !witness.state_indices.is_empty() {
                return Err(RaikoError::Preflight(format!(
                    "Etna execution witness at height {height} contains unresolved shared state indices"
                )));
            }
            if let Some(budget) = budget.as_deref_mut() {
                budget.charge_witness(witness)?;
            }
        }
        // The provider takes execution heights and derives the parent height internally.
        let target_chunk;
        let targets = if heights.len() == count {
            storage_targets
        } else {
            target_chunk = storage_targets[start..end].to_vec();
            &target_chunk
        };
        let proof_nodes = provider
            .batch_storage_proof_witnesses(heights, targets)
            .await?;
        require_batch_len("storage proof", proof_nodes.len(), heights.len())?;
        for (witness, nodes) in chunk.iter_mut().zip(proof_nodes) {
            if let Some(budget) = budget.as_deref_mut() {
                budget.charge_nodes(&nodes)?;
            }
            let mut state = std::mem::take(&mut witness.state);
            state.extend(nodes);
            witness.state = ExecutionWitness::canonicalize_state_nodes(state);
            witness.headers.clear();
        }
        witnesses.append(&mut chunk);
    }
    Ok(witnesses)
}

fn require_batch_len(kind: &str, actual: usize, expected: usize) -> RaikoResult<()> {
    if actual != expected {
        return Err(RaikoError::Preflight(format!(
            "Etna execution {kind} batch length {actual} differs from requested count {expected}"
        )));
    }
    Ok(())
}

fn validate_header_window<'a>(
    heights: &[u64],
    window: impl Iterator<Item = &'a Header>,
) -> RaikoResult<Vec<WitnessHeader>> {
    let mut headers: Vec<WitnessHeader> = Vec::with_capacity(heights.len());
    for (&height, header) in heights.iter().zip(window) {
        if header.number != height {
            return Err(RaikoError::Preflight(format!(
                "Etna execution block number mismatch: requested {height}, received {}",
                header.number
            )));
        }
        if let Some(parent) = headers.last()
            && parent.hash != header.parent_hash
        {
            return Err(RaikoError::Preflight(format!(
                "Etna execution parent hash mismatch at height {height}"
            )));
        }
        headers.push(WitnessHeader::from_header(header.clone()));
    }
    Ok(headers)
}

#[cfg(test)]
mod tests;
