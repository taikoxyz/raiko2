//! Host collection of execution resources for a caller-selected Etna range.

use alloy_consensus::Header;
use alloy_primitives::U256;
use alloy_rlp::Encodable;
use raiko2_primitives::{ExecutionWitness, RaikoError, RaikoResult, WitnessStateNode};
use raiko2_primitives_shasta::ANCESTOR_HEADER_WINDOW_LIMIT;
use raiko2_protocol_etna::input::LandStatementInput;
use raiko2_provider::{Provider, StorageProofTargets};
use reth_ethereum_primitives::Block;

const UINT48_MAX: u64 = (1 << 48) - 1;

const METERED_BLOCK_BATCH: usize = 32;
const METERED_WITNESS_BATCH: usize = 8;

pub(super) struct ResourceBudget {
    remaining: usize,
    metadata: usize,
}

impl ResourceBudget {
    #[cfg(feature = "etna-host")]
    pub(super) fn new(max_bytes: usize) -> Self {
        use raiko2_guest_common::etna::wire::RAIKO2_ETNA_MAX_METADATA_BYTES;
        Self {
            remaining: max_bytes,
            // Only the raw execution code and node frames can exceed the metadata budget.
            metadata: max_bytes.min(RAIKO2_ETNA_MAX_METADATA_BYTES),
        }
    }

    pub(super) fn charge(&mut self, bytes: usize, context: &str) -> RaikoResult<()> {
        Self::debit(&mut self.metadata, bytes, context)?;
        self.charge_total(bytes, context)
    }

    fn charge_total(&mut self, bytes: usize, context: &str) -> RaikoResult<()> {
        Self::debit(&mut self.remaining, bytes, context)
    }

    fn debit(remaining: &mut usize, bytes: usize, context: &str) -> RaikoResult<()> {
        *remaining = remaining.checked_sub(bytes).ok_or_else(|| {
            RaikoError::EtnaResourceLimit(format!(
                "Etna {context} exceeds aggregate resource byte limit"
            ))
        })?;
        Ok(())
    }

    #[cfg(feature = "etna-host")]
    pub(super) fn charge_witness(&mut self, witness: &ExecutionWitness) -> RaikoResult<()> {
        for node in &witness.state {
            self.charge(node.bytes().len(), "L1 witness state nodes")?;
            self.charge(32, "L1 witness node hashes")?;
        }
        for code in &witness.codes {
            self.charge(code.len(), "L1 witness code")?;
        }
        self.charge_keys(witness)
    }

    fn charge_keys(&mut self, witness: &ExecutionWitness) -> RaikoResult<()> {
        for key in &witness.keys {
            self.charge(key.len(), "witness keys")?;
        }
        Ok(())
    }

    fn charge_execution_nodes(&mut self, nodes: &[WitnessStateNode]) -> RaikoResult<()> {
        for node in nodes {
            self.charge_total(node.bytes().len(), "witness state nodes")?;
        }
        self.charge(nodes.len() * size_of::<u32>(), "witness state indices")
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
    /// Headers preceding `parent_header` in the first BLOCKHASH window, oldest first.
    pub ancestor_headers: Vec<Header>,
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
    let first_ancestor = first_execution_height.saturating_sub(ANCESTOR_HEADER_WINDOW_LIMIT as u64);
    let heights = (first_ancestor..=last.to::<u64>()).collect::<Vec<_>>();
    let covered_start = heights.len() - block_count;
    let execution_heights = &heights[covered_start..];
    let ancestor_heights = &heights[..covered_start];
    let mut ancestor_headers =
        collect_ancestor_headers(provider, ancestor_heights, budget.as_deref_mut()).await?;
    let blocks = collect_blocks(provider, execution_heights, budget.as_deref_mut()).await?;
    validate_header_window(
        statement,
        &heights,
        ancestor_headers
            .iter()
            .chain(blocks.iter().map(|block| &block.header)),
    )?;

    if blocks[blocks.len() - 1].header.state_root != statement.input.last_state_root {
        return Err(RaikoError::Preflight(format!(
            "Etna terminal state root mismatch at height {last}"
        )));
    }

    let parent_header = ancestor_headers.pop().ok_or_else(|| {
        RaikoError::Preflight("Etna execution parent header is missing".to_owned())
    })?;
    let witnesses = collect_witnesses(
        provider,
        execution_heights,
        &blocks,
        storage_targets,
        budget,
    )
    .await?;
    Ok(EtnaExecutionResources {
        parent_header,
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
    blocks: &[Block],
    storage_targets: &StorageProofTargets,
    mut budget: Option<&mut ResourceBudget>,
) -> RaikoResult<Vec<ExecutionWitness>> {
    let count = blocks.len();
    let witness_batch = if budget.is_some() {
        METERED_WITNESS_BATCH
    } else {
        count
    };
    #[cfg(feature = "etna-host")]
    let mut reader = provider.etna_witness_reader();
    let mut witnesses = Vec::with_capacity(count);
    for (index, heights) in execution_heights.chunks(witness_batch).enumerate() {
        let start = index * witness_batch;
        let end = start + heights.len();
        #[cfg(feature = "etna-host")]
        let paged = if let Some(source) = &mut reader {
            source
                .try_batch_charging(&blocks[start..end], |bytes| {
                    if let Some(budget) = budget.as_deref_mut() {
                        budget.charge_total(bytes, "shared witness code")?;
                    }
                    Ok(())
                })
                .await?
        } else {
            None
        };
        #[cfg(not(feature = "etna-host"))]
        let paged: Option<Vec<ExecutionWitness>> = None;

        let mut chunk = if let Some(chunk) = paged {
            chunk
        } else {
            #[cfg(feature = "etna-host")]
            {
                reader = None;
            }
            let chunk = provider.batch_witnesses(heights).await?;
            if let Some(budget) = budget.as_deref_mut() {
                for code in chunk.iter().flat_map(|w| &w.codes) {
                    budget.charge_total(code.len(), "witness code")?;
                }
            }
            chunk
        };
        require_batch_len("witness", chunk.len(), heights.len())?;
        for (witness, height) in chunk.iter().zip(heights) {
            if !witness.state_indices.is_empty() {
                return Err(RaikoError::Preflight(format!(
                    "Etna execution witness at height {height} contains unresolved shared state indices"
                )));
            }
            if let Some(budget) = budget.as_deref_mut() {
                budget.charge_execution_nodes(&witness.state)?;
                budget.charge_keys(witness)?;
                budget.charge(
                    witness.codes.len() * size_of::<u32>(),
                    "witness code indices",
                )?;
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
                budget.charge_execution_nodes(&nodes)?;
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
    statement: &LandStatementInput,
    heights: &[u64],
    window: impl Iterator<Item = &'a Header>,
) -> RaikoResult<()> {
    let parent = statement.input.parent_height.to::<u64>();
    let mut previous_hash = None;
    for (&height, header) in heights.iter().zip(window) {
        if header.number != height {
            return Err(RaikoError::Preflight(format!(
                "Etna execution block number mismatch: requested {height}, received {}",
                header.number
            )));
        }
        if previous_hash.is_some_and(|hash| hash != header.parent_hash) {
            return Err(RaikoError::Preflight(format!(
                "Etna execution parent hash mismatch at height {height}"
            )));
        }
        let hash = header.hash_slow();
        if height == parent && hash != statement.parent_hash {
            return Err(RaikoError::Preflight(format!(
                "Etna origin execution hash mismatch at height {parent}"
            )));
        }
        previous_hash = Some(hash);
    }
    if previous_hash != Some(statement.input.last_block_hash) {
        return Err(RaikoError::Preflight(format!(
            "Etna terminal execution hash mismatch at height {}",
            statement.input.last_height
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
