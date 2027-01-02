//! Owned, provisional native transport for the existing Etna range verifier.
//!
//! Every field is an untrusted request. The caller supplies authenticated range/domain context,
//! phase-one profile, L1 reference authority, history limits and EVM configuration separately.
//! Context, Inbox proofs, timing/rules and committee/QC obligations remain with the composing
//! caller. This carrier does not authorize signing or define an on-chain ABI.
//!
//! Cap encoded input bytes before deserializing: serde itself does not bound allocations.
//! New carrier fields reject unknown JSON keys. Reused upstream execution and Comet headers
//! retain their existing serde formats and unknown-field behavior.

use alloc::vec::Vec;
use alloy_consensus::Header;
use alloy_primitives::{Address, B256, U256, bytes::Bytes};
use serde::{Deserialize, Serialize};
use tendermint::block::Header as CometHeader;

use crate::{
    l1_history::{
        AnchorHeaderWitness, HistoryHop, HistoryProof, L1HistoryError, L1HistoryLimits,
        L1HistoryProof,
    },
    statement::{LandInput, LandStatement},
};

/// Inputs for the 15-word statement, including the L2 ID and Q height for validation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LandStatementInput {
    /// Requested L1 chain ID.
    pub l1_chain_id: U256,
    /// Requested L2 chain ID.
    pub l2_chain_id: U256,
    /// Requested Inbox address.
    pub inbox: Address,
    /// Requested generation.
    pub generation: U256,
    /// Execution block hash at the excluded origin.
    pub parent_hash: B256,
    /// Comet block hash at the excluded origin.
    pub parent_comet_hash: B256,
    /// Requested deployment configuration commitment.
    pub config_hash: B256,
    /// Six-field landing input.
    pub input: LandInput,
    /// Hash of the explicit L1 reference Q.
    pub l1_reference_block_hash: B256,
    /// Original ordered blob versioned hashes.
    pub blob_hashes: Vec<B256>,
    /// Original cut leaves in height order.
    pub cut_leaves: Vec<B256>,
}

impl LandStatementInput {
    /// Borrows the exact supplied values; this does not authenticate them.
    #[must_use]
    pub fn as_statement(&self) -> LandStatement<'_> {
        LandStatement {
            l1_chain_id: self.l1_chain_id,
            l2_chain_id: self.l2_chain_id,
            inbox: self.inbox,
            generation: self.generation,
            parent_hash: self.parent_hash,
            parent_comet_hash: self.parent_comet_hash,
            config_hash: self.config_hash,
            input: self.input.clone(),
            l1_reference_block_hash: self.l1_reference_block_hash,
            blob_hashes: &self.blob_hashes,
            cut_leaves: &self.cut_leaves,
        }
    }
}

impl From<&LandStatement<'_>> for LandStatementInput {
    fn from(value: &LandStatement<'_>) -> Self {
        Self {
            l1_chain_id: value.l1_chain_id,
            l2_chain_id: value.l2_chain_id,
            inbox: value.inbox,
            generation: value.generation,
            parent_hash: value.parent_hash,
            parent_comet_hash: value.parent_comet_hash,
            config_hash: value.config_hash,
            input: value.input.clone(),
            l1_reference_block_hash: value.l1_reference_block_hash,
            blob_hashes: value.blob_hashes.to_vec(),
            cut_leaves: value.cut_leaves.to_vec(),
        }
    }
}

/// Raw anchor and its descending path from the next higher anchor or Q.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnchorHeaderInput {
    /// Original execution header, without normalization.
    pub raw_header: Vec<u8>,
    /// Strictly descending headers between the two ends of this path.
    pub intermediates: Vec<HistoryHop>,
    /// Opening for the final step. Direct Q and direct parents need no opening.
    pub proof: Option<HistoryProof>,
}

impl AnchorHeaderInput {
    fn as_witness(&self) -> AnchorHeaderWitness<'_> {
        AnchorHeaderWitness {
            raw_header: &self.raw_header,
            intermediates: &self.intermediates,
            proof: self.proof.as_ref(),
        }
    }
}

/// Untrusted L1 history for a single caller-selected execution reference Q.
/// Traverse anchors in reverse order so that the links to Q are shared.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnchoredL1Blocks {
    /// Original raw execution header for Q.
    pub reference_header: Vec<u8>,
    /// Distinct covered anchors in increasing execution-height order.
    pub anchors: Vec<AnchorHeaderInput>,
}

impl AnchoredL1Blocks {
    /// Builds borrowed views after checking operator limits. The callback must
    /// authenticate the witness with [`crate::l1_history::verify_l1_history`].
    ///
    /// # Errors
    /// Returns [`L1HistoryError::Budget`] before allocating an oversized view.
    pub fn with_proof<T>(
        &self,
        limits: L1HistoryLimits,
        callback: impl for<'a> FnOnce(L1HistoryProof<'a>) -> T,
    ) -> Result<T, L1HistoryError> {
        let anchors = self.anchors.iter().map(AnchorHeaderInput::as_witness);
        limits.check(&self.reference_header, anchors.clone())?;
        let anchors: Vec<_> = anchors.collect();
        Ok(callback(L1HistoryProof {
            reference_header: &self.reference_header,
            anchors: &anchors,
            limits,
        }))
    }
}

impl From<L1HistoryProof<'_>> for AnchoredL1Blocks {
    fn from(value: L1HistoryProof<'_>) -> Self {
        Self {
            reference_header: value.reference_header.to_vec(),
            anchors: value
                .anchors
                .iter()
                .map(|anchor| AnchorHeaderInput {
                    raw_header: anchor.raw_header.to_vec(),
                    intermediates: anchor.intermediates.to_vec(),
                    proof: anchor.proof.cloned(),
                })
                .collect(),
        }
    }
}

/// Original Comet/execution material for one block, before authentication.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RangeBlockInput {
    /// Supplied Comet header using its existing transport representation.
    #[serde(with = "crate::compact::comet_header")]
    pub comet_header: CometHeader,
    /// Original Comet transaction bytes in supplied order.
    pub comet_transactions: Vec<Vec<u8>>,
    /// Supplied execution header using its existing transport representation.
    #[serde(with = "crate::compact::header")]
    pub execution_header: Header,
    /// Exact original EIP2718 execution transactions in supplied order.
    pub execution_transactions: Vec<Vec<u8>>,
}

/// Provisional owned native input, excluding all caller authority and execution resources.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RangeInput<B = RangeBlockInput> {
    /// Complete supplied range in original order.
    pub blocks: Vec<B>,
    /// Complete requested landing statement.
    pub statement: LandStatementInput,
    /// Supplied excluded execution parent, authenticated by the caller's context.
    #[serde(with = "crate::compact::header")]
    pub parent_execution_header: Header,
    /// Q-relative L1 anchor headers and their shared authentication material.
    pub l1_history: AnchoredL1Blocks,
}

/// Owned proof resources for one distinct L1 anchor; its root is derived by the verifier.
///
/// `W` is the caller's existing account/storage witness type. The generic carrier avoids a
/// second proof representation and does not make a deserialized witness authoritative.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct L1CommitteeInput<W> {
    /// Number matched against an authenticated L1 header, never an independent root.
    pub anchor_number: u64,
    /// Existing account/storage proof resources for Inbox slots 255 and 256.
    pub witness: W,
    /// Preimage that must match the proven anchor fallback-key hash.
    pub fallback_keys: etna_core::fallback::FallbackKeys,
}

/// Owned parent consensus bootstrap, required only when p exceeds the generation origin.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParentConsensusInput {
    /// Existing Comet header representation, hashed against the authenticated parent identity.
    #[serde(with = "crate::compact::comet_header")]
    pub header: CometHeader,
    /// Native keys and powers that must open the parent's `validators_hash`.
    pub active: Vec<(etna_core::key::ConsensusKey, u64)>,
    /// Native keys and powers that must open the parent's `next_validators_hash`.
    pub next: Vec<(etna_core::key::ConsensusKey, u64)>,
    /// Exact raw p-anchor header used only by the parent-anchor exception.
    pub anchor_header: Vec<u8>,
}

/// Owned consensus inputs consumed by the state-authenticated native range verifier.
///
/// Original native blocks and certificates remain canonical protobuf bytes. Only the parent
/// bootstrap supplies sets directly, and its keys/powers are checked against the actual parent
/// header. Every later set is derived from authenticated state by the shared committee core.
/// No context, resource limit, signer authorization, or host-verified flag is carried here.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsensusInput<W> {
    /// Original canonical native Comet block bytes for every covered height.
    /// Encoded like `Vec<u8>`, but can share the buffer of a decoded packet.
    #[serde(deserialize_with = "crate::compact::number_arrays")]
    pub original_blocks: Vec<Bytes>,
    /// Exactly the required standalone native certificates, in ascending height order.
    #[serde(with = "crate::compact::byte_strings")]
    pub required_commits: Vec<Vec<u8>>,
    /// Preimage of the generation origin's fixed fallback hash.
    pub origin_fallback_keys: etna_core::fallback::FallbackKeys,
    /// Existing Inbox account/storage resources under the authenticated L1 reference root.
    pub reference_state: W,
    /// Existing resources for each distinct covered or parent anchor, in increasing number order.
    pub anchors: Vec<L1CommitteeInput<W>>,
    /// Parent bootstrap required exactly when p is above the generation origin.
    pub parent: Option<ParentConsensusInput>,
}

/// Headers paired by position with canonical protobufs in `ConsensusInput::original_blocks`.
/// The guest derives both transaction lists from those bodies.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsensusBlockInput {
    /// Checked against the canonical Comet block.
    #[serde(with = "crate::compact::comet_header")]
    pub comet_header: CometHeader,
    /// Checked against the original execution item in that block.
    #[serde(with = "crate::compact::header")]
    pub execution_header: Header,
}

/// Owned range plus its native committee, original-body and certificate proof resources.
///
/// The caller supplies block execution witnesses, ancestor headers and shared nodes separately.
/// The guest instantiates `W` with the existing execution-witness type; serialization conveys
/// no authority. Encoded input bytes must be capped before deserializing this transport.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsensusRangeInput<W> {
    /// Existing owned DA/range/L1 history request.
    pub range: RangeInput<ConsensusBlockInput>,
    /// Original native consensus bytes and existing state proof resources.
    pub consensus: ConsensusInput<W>,
}
