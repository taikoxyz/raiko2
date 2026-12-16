//! Build one descending chain of execution history proofs from Q through all covered anchors.

use alloy_primitives::{B256, U256};
use etna_core::l1_header::L1HeaderView;
use futures::{StreamExt, future::join_all, stream};
use raiko2_primitives::{RaikoError, RaikoResult};
use raiko2_protocol_etna::{
    input::{AnchorHeaderInput, AnchoredL1Blocks},
    l1_history::{HISTORY_WINDOW, HistoryHop, HistoryProof, L1HistoryLimits, verify_l1_history},
};

use super::EtnaL1Source;

const PARENT_PREFETCH: usize = 4;

/// Exact statement reference and sorted covered anchors, with authenticated operator limits.
#[derive(Clone, Debug)]
pub struct EtnaHistoryRequest {
    pub l1_chain_id: u64,
    pub reference_number: u64,
    pub reference_hash: B256,
    pub reference_header: Vec<u8>,
    pub anchor_headers: Vec<Vec<u8>>,
    pub limits: L1HistoryLimits,
}

fn fail(message: impl std::fmt::Display) -> RaikoError {
    RaikoError::Preflight(format!("Etna L1 history: {message}"))
}

/// Collect and verify the history linking the supplied anchors to Q. The caller already
/// accounted for Q and the anchor headers. Charge incremental proof and intermediate bytes
/// before retaining each new hop.
///
/// # Errors
/// Rejects invalid anchors, unsupported history outside the bounded parent fallback,
/// malformed RPC results, exhausted resource budgets and invalid native proofs.
pub async fn collect_history(
    source: &dyn EtnaL1Source,
    request: &EtnaHistoryRequest,
    mut charge: impl FnMut(usize) -> RaikoResult<()>,
) -> RaikoResult<AnchoredL1Blocks> {
    let mut remaining = request.limits;
    remaining.max_headers = remaining
        .max_headers
        .checked_sub(request.anchor_headers.len() + 1)
        .ok_or_else(|| fail("header budget exceeded"))?;
    let mut upper = L1HeaderView::from_raw(&request.reference_header).map_err(fail)?;
    if upper.hash() != request.reference_hash || upper.number() != request.reference_number {
        return Err(fail("reference identity mismatch"));
    }
    let mut anchors = Vec::with_capacity(request.anchor_headers.len());
    for raw in request.anchor_headers.iter().rev() {
        let lower = L1HeaderView::from_raw(raw).map_err(fail)?;
        if lower.number() >= upper.number()
            && !(anchors.is_empty() && raw == &request.reference_header)
        {
            return Err(fail(
                "anchors must be strictly increasing and end at or below Q",
            ));
        }
        anchors.push(collect_segment(source, upper, lower, &mut remaining, &mut charge).await?);
        upper = lower;
    }
    anchors.reverse();

    let history = AnchoredL1Blocks {
        reference_header: request.reference_header.clone(),
        anchors,
    };
    history
        .with_proof(request.limits, |proof| {
            verify_l1_history(
                U256::from(request.l1_chain_id),
                request.reference_number,
                request.reference_hash,
                &proof,
            )
            .map(|_| ())
        })
        .map_err(fail)?
        .map_err(fail)?;
    Ok(history)
}

async fn collect_segment(
    source: &dyn EtnaL1Source,
    upper: L1HeaderView<'_>,
    lower: L1HeaderView<'_>,
    remaining: &mut L1HistoryLimits,
    charge: &mut impl FnMut(usize) -> RaikoResult<()>,
) -> RaikoResult<AnchorHeaderInput> {
    let mut anchor = AnchorHeaderInput {
        raw_header: lower.raw().to_vec(),
        intermediates: Vec::new(),
        proof: None,
    };
    let (mut number, mut hash, mut parent) = (upper.number(), upper.hash(), upper.parent_hash());
    // Even full-window jumps need one intermediate header between each pair of hops.
    if (number - lower.number())
        .div_ceil(HISTORY_WINDOW)
        .saturating_sub(1)
        > remaining.max_headers as u64
    {
        return Err(fail("intermediate header budget exceeded"));
    }
    let mut parents_only = false;
    let mut candidates = None;
    while number > lower.number() {
        let distance = number - lower.number();
        let jump = number.saturating_sub(HISTORY_WINDOW).max(lower.number());
        let opening = if distance > 1 && !parents_only {
            source.history_proof(hash, jump).await?
        } else {
            None
        };
        let (next, expected, proof) = if let Some((target, proof)) = opening {
            charge_proof(remaining, &proof, charge)?;
            (jump, target, Some(proof))
        } else {
            // Do not probe every intervening state on providers lacking historical proofs.
            // Reject an unaffordable walk before making any parent RPC calls.
            if distance - 1 > remaining.max_headers as u64 {
                return Err(fail(
                    "parent chain exceeds L1 header budget, historical proofs required",
                ));
            }
            if !parents_only && distance > PARENT_PREFETCH as u64 {
                // Finish each batch before a hash-pinned fallback can block polling
                // other RPCs past their deadlines. join_all preserves height order.
                candidates = Some(
                    stream::iter((lower.number() + 1..number).rev())
                        .map(|height| source.parent_candidate(height))
                        .chunks(PARENT_PREFETCH)
                        .then(join_all)
                        .flat_map(stream::iter),
                );
            }
            parents_only = true;
            (number - 1, parent, None)
        };
        if next == lower.number() {
            if expected != lower.hash() {
                return Err(fail(format!("anchor hash mismatch at {next}")));
            }
            anchor.proof = proof;
            break;
        }
        remaining.max_headers = remaining
            .max_headers
            .checked_sub(1)
            .ok_or_else(|| fail("intermediate header budget exceeded"))?;
        let candidate = match &mut candidates {
            Some(headers) => headers.next().await.flatten(),
            None => None,
        };
        let raw_header = match candidate {
            Some((selected, result)) if selected == expected => result?,
            _ => source.linked_header(next, expected).await?,
        };
        charge(raw_header.len())?;
        let header = L1HeaderView::from_raw(&raw_header).map_err(fail)?;
        if header.number() != next || header.hash() != expected {
            return Err(fail(format!(
                "intermediate header identity mismatch at {next}"
            )));
        }
        (number, hash, parent) = (next, expected, header.parent_hash());
        anchor.intermediates.push(HistoryHop { raw_header, proof });
    }
    Ok(anchor)
}

fn charge_proof(
    remaining: &mut L1HistoryLimits,
    proof: &HistoryProof,
    charge: &mut impl FnMut(usize) -> RaikoResult<()>,
) -> RaikoResult<()> {
    charge(size_of::<u64>() + size_of::<U256>() + size_of::<B256>())?;
    for path in [&proof.account_proof, &proof.storage_proof] {
        remaining.max_proof_nodes = remaining
            .max_proof_nodes
            .checked_sub(path.len())
            .ok_or_else(|| fail("proof node budget exceeded"))?;
        for node in path {
            charge(node.len())?;
        }
    }
    Ok(())
}
