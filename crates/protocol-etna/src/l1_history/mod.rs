//! Authenticate the distinct execution anchors of a range under one landing reference Q.
//!
//! Walk backwards from Q through the required anchors, sharing every verified prefix.
//! Each descending step uses either the next block's parent hash or an EIP-2935
//! account and storage opening under that block's authenticated state root.

use alloc::vec::Vec;
use alloy_consensus::TrieAccount;
use alloy_primitives::{Address, B256, Bytes, U256, address, b256, keccak256};
use etna_core::l1_header::{L1HeaderView, MAX_HEADER_BYTES};
use serde::{Deserialize, Serialize};

use crate::anchor::verify_path;

/// EIP-2935 execution history contract.
pub const HISTORY_ADDRESS: Address = address!("0000F90827F1C53a10cb7A02335B175320002935");
/// Keccak of the required EIP-2935 runtime (PROOF-6.2-34a).
pub const HISTORY_CODE_HASH: B256 =
    b256!("6e49e66782037c0555897870e29fa5e552daf4719552131a0abce779daec0a5d");
/// Number of preceding block hashes available at any one source header.
pub const HISTORY_WINDOW: u64 = 8191;

/// Operator limits, never supplied by the witness.
#[derive(Clone, Copy, Debug)]
pub struct L1HistoryLimits {
    /// Maximum raw header occurrences, including Q, anchors and intermediate headers.
    pub max_headers: usize,
    /// Maximum total account and storage path nodes across all links.
    pub max_proof_nodes: usize,
}

/// Opening at the source header. The verifier fixes the address and runtime hash
/// and derives both the storage key and its required value from the target header.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryProof {
    /// History contract account nonce.
    pub nonce: u64,
    /// History contract account balance.
    pub balance: U256,
    /// Storage trie root committed by the proven account.
    pub storage_root: B256,
    /// Ordered account path under the source state root.
    pub account_proof: Vec<Bytes>,
    /// Ordered storage path under the proven storage root.
    pub storage_proof: Vec<Bytes>,
}

/// An intermediate header between two requested heights, exclusive of both ends.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryHop {
    /// Exact RLP bytes of the lower header.
    pub raw_header: Bytes,
    /// Absent for a direct parent link.
    pub proof: Option<HistoryProof>,
}

/// Borrowed material reaching one covered anchor from the next higher anchor or Q.
#[derive(Clone, Copy, Debug)]
pub struct AnchorHeaderWitness<'a> {
    /// Original raw execution header.
    pub raw_header: &'a [u8],
    /// Intermediate headers in descending traversal order.
    pub intermediates: &'a [HistoryHop],
    /// Opening for the final step, absent for a direct parent or Q itself.
    pub proof: Option<&'a HistoryProof>,
}

/// Native borrowed witness for one explicit landing reference.
#[derive(Clone, Copy, Debug)]
pub struct L1HistoryProof<'a> {
    /// Exact raw execution reference header.
    pub reference_header: &'a [u8],
    /// All requested anchors sorted by strictly increasing height.
    pub anchors: &'a [AnchorHeaderWitness<'a>],
    /// Caller-authenticated resource policy.
    pub limits: L1HistoryLimits,
}

/// Failure authenticating the supplied L1 history.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum L1HistoryError {
    /// The input exceeds its configured resource allowance.
    #[error("L1 history count or byte budget exceeded")]
    Budget,
    /// Invalid raw header framing.
    #[error("invalid L1 history header")]
    Header,
    /// Reference, parent link or descending heights disagree.
    #[error("L1 history reference or anchor identity mismatch")]
    Identity,
    /// The caller named an unsupported L1.
    #[error("unsupported L1 history chain")]
    Schema,
    /// Incorrect history account or storage opening.
    #[error("invalid EIP-2935 history proof")]
    Merkle,
    /// Missing or redundant history material.
    #[error("empty or inconsistent L1 history witness")]
    Shape,
}

impl L1HistoryLimits {
    pub(crate) fn check<'a>(
        self,
        reference: &[u8],
        anchors: impl Iterator<Item = AnchorHeaderWitness<'a>>,
    ) -> Result<(), L1HistoryError> {
        let mut headers = self.max_headers;
        let mut nodes = self.max_proof_nodes;
        let mut charge = |raw: &[u8], proof: Option<&HistoryProof>| {
            if raw.len() > MAX_HEADER_BYTES {
                return Err(L1HistoryError::Budget);
            }
            headers = headers.checked_sub(1).ok_or(L1HistoryError::Budget)?;
            if let Some(proof) = proof {
                for path in [&proof.account_proof, &proof.storage_proof] {
                    // A hashed 64-nibble key has at most 65 path nodes.
                    // A branch has at most 17 encoded child references plus its list prefix.
                    if path.len() > 65 || path.iter().any(|node| node.len() > 17 * 33 + 3) {
                        return Err(L1HistoryError::Budget);
                    }
                    nodes = nodes
                        .checked_sub(path.len())
                        .ok_or(L1HistoryError::Budget)?;
                }
            }
            Ok(())
        };
        charge(reference, None)?;
        for anchor in anchors {
            charge(anchor.raw_header, anchor.proof)?;
            for hop in anchor.intermediates {
                charge(&hop.raw_header, hop.proof.as_ref())?;
            }
        }
        Ok(())
    }
}

fn verify_step<'a>(
    source: L1HeaderView<'_>,
    raw: &'a [u8],
    proof: Option<&HistoryProof>,
) -> Result<L1HeaderView<'a>, L1HistoryError> {
    let target = L1HeaderView::from_raw(raw).map_err(|_| L1HistoryError::Header)?;
    let distance = source
        .number()
        .checked_sub(target.number())
        .filter(|n| (1..=HISTORY_WINDOW).contains(n))
        .ok_or(L1HistoryError::Identity)?;
    let Some(proof) = proof else {
        if distance != 1 || source.parent_hash() != target.hash() {
            return Err(L1HistoryError::Identity);
        }
        return Ok(target);
    };

    let account = TrieAccount {
        nonce: proof.nonce,
        balance: proof.balance,
        storage_root: proof.storage_root,
        code_hash: HISTORY_CODE_HASH,
    };
    verify_path(
        source.state_root(),
        keccak256(HISTORY_ADDRESS),
        Some(alloy_rlp::encode(account)),
        &proof.account_proof,
    )
    .map_err(|_| L1HistoryError::Merkle)?;

    // Solidity storage uses the RLP integer (with leading zero bytes stripped).
    let slot = U256::from(target.number() % HISTORY_WINDOW).to_be_bytes::<32>();
    verify_path(
        proof.storage_root,
        keccak256(slot),
        Some(alloy_rlp::encode(U256::from_be_bytes(target.hash().0))),
        &proof.storage_proof,
    )
    .map_err(|_| L1HistoryError::Merkle)?;
    Ok(target)
}

/// Verifies a single descending path and returns only the requested anchors in ascending order.
/// The range verifier checks their exact coverage and the generation's minimum anchor height.
/// All intermediate headers must be strictly higher than the oldest covered anchor.
///
/// # Errors
/// Rejects unknown L1 profiles, bad bounds, malformed or out-of-order headers,
/// mismatched reference identity and any unproven link.
pub fn verify_l1_history<'a>(
    chain_id: U256,
    reference_number: u64,
    reference_hash: B256,
    proof: &L1HistoryProof<'a>,
) -> Result<Vec<L1HeaderView<'a>>, L1HistoryError> {
    proof
        .limits
        .check(proof.reference_header, proof.anchors.iter().copied())?;
    if proof.anchors.is_empty() {
        return Err(L1HistoryError::Shape);
    }
    if !matches!(
        u64::try_from(chain_id),
        Ok(1 | 11_155_111 | 32_382 | 560_048)
    ) {
        return Err(L1HistoryError::Schema);
    }
    let q = L1HeaderView::from_raw(proof.reference_header).map_err(|_| L1HistoryError::Header)?;
    if q.number() != reference_number || q.hash() != reference_hash {
        return Err(L1HistoryError::Identity);
    }
    let mut source = q;
    let mut headers = Vec::with_capacity(proof.anchors.len());
    for anchor in proof.anchors.iter().rev() {
        if headers.is_empty() && anchor.raw_header == q.raw() {
            if !anchor.intermediates.is_empty() || anchor.proof.is_some() {
                return Err(L1HistoryError::Shape);
            }
        } else {
            for hop in anchor.intermediates {
                source = verify_step(source, &hop.raw_header, hop.proof.as_ref())?;
            }
            source = verify_step(source, anchor.raw_header, anchor.proof)?;
        }
        headers.push(source);
    }
    headers.reverse();
    Ok(headers)
}
