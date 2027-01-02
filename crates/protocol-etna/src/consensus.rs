//! Shared committee arithmetic and origin storage layout for native consensus composition.
//!
//! This module never treats supplied storage words as authenticated. The guest composer reads
//! them with the existing sparse-state reader under its verified L1/L2 headers, then uses these
//! pure helpers. A signer source label never contributes to the validator commitment.

use alloc::{boxed::Box, rc::Rc, vec::Vec};
use alloy_primitives::{B256, U256, keccak256};
use etna_core::{
    comet::validators::Validators,
    committee::{decide, needs_records},
    fallback::FallbackKeys,
    key::ConsensusKey,
    params::{MIN_MAX_ANCHOR_AGE, UINT48_MAX},
    staking::{RECORD_COUNT, StakingWords},
    types::GenerationRecord,
};

/// Incorrect origin words, fallback preimage, or signer metadata.
#[derive(Debug, thiserror::Error)]
pub enum ConsensusError {
    /// An origin word is noncanonical, carries invalid timing, or disagrees with the generation.
    #[error("invalid generation origin record")]
    Origin,
    /// The supplied fallback key list does not open the applicable storage commitment.
    #[error("fallback keys do not match authenticated commitment")]
    FallbackHash,
    /// The derived native set cannot satisfy the canonical native validator constraints.
    #[error("invalid derived native validators")]
    Validators,
}

/// The five consecutive Inbox origin words at mapping slot 258 for this generation.
#[must_use]
pub fn origin_slots(generation: u64) -> [B256; 5] {
    let mut preimage = [0u8; 64];
    preimage[..32].copy_from_slice(&U256::from(generation).to_be_bytes::<32>());
    preimage[32..].copy_from_slice(&U256::from(258).to_be_bytes::<32>());
    let base = U256::from_be_bytes(keccak256(preimage).0);
    core::array::from_fn(|offset| B256::from(base.wrapping_add(U256::from(offset))))
}

/// Q opens the current origin plus S and `L1_0` from generation zero after recovery.
/// During generation zero the five current words already include both start fields.
#[must_use]
pub fn reference_origin_slots(generation: u64) -> alloc::vec::Vec<B256> {
    let mut slots = origin_slots(generation).to_vec();
    if generation != 0 {
        slots.extend_from_slice(&origin_slots(0)[..2]);
    }
    slots
}

/// Reads the current origin and the deployment start height S from Q's ordered openings.
///
/// # Errors
/// Rejects a missing start record (zero L1 block), an invalid width or length, or an origin
/// preceding the deployment start. The caller authenticates the rest with [`authenticate_origin`].
pub fn reference_origin(
    generation: u64,
    words: &[U256],
) -> Result<(&[U256; 5], u64), ConsensusError> {
    let (current, extra) = words
        .split_first_chunk::<5>()
        .ok_or(ConsensusError::Origin)?;
    let (height, number) = match (generation, extra) {
        (0, []) => (current[0], current[1]),
        (1.., [height, number]) => (*height, *number),
        _ => return Err(ConsensusError::Origin),
    };
    if number.is_zero()
        || height > current[0]
        || number > current[1]
        || current[0] > U256::from(UINT48_MAX)
        || current[1] > U256::from(UINT48_MAX)
    {
        return Err(ConsensusError::Origin);
    }
    Ok((current, height.to::<u64>()))
}

/// Checks a proven origin record and its fallback preimage against the range's generation origin.
///
/// # Errors
/// Rejects noncanonical words, invalid generation timing, an unexpected origin height,
/// and a fallback hash mismatch.
pub fn authenticate_origin(
    words: &[U256; 5],
    expected_height: u64,
    fallback: &FallbackKeys,
) -> Result<GenerationRecord, ConsensusError> {
    let narrow = |word| {
        u64::try_from(word)
            .ok()
            .filter(|height| *height <= UINT48_MAX)
    };
    let start_height = narrow(words[0]).ok_or(ConsensusError::Origin)?;
    let l1_number = narrow(words[1]).ok_or(ConsensusError::Origin)?;
    let l1_timestamp = narrow(words[2]).ok_or(ConsensusError::Origin)?;
    if start_height != expected_height {
        return Err(ConsensusError::Origin);
    }
    let fallback_keys_hash = B256::from(words[3]);
    if fallback.hash() != fallback_keys_hash {
        return Err(ConsensusError::FallbackHash);
    }
    // The generation snapshots the Inbox implementation's immutable age limit at creation.
    let max_anchor_age = narrow(words[4])
        .filter(|age| *age >= MIN_MAX_ANCHOR_AGE)
        .ok_or(ConsensusError::Origin)?;
    Ok(GenerationRecord {
        start_height,
        l1_number,
        l1_timestamp,
        fallback_keys_hash,
        max_anchor_age,
    })
}

/// Applies the authoritative shared-core decision to the complete authenticated snapshot.
///
/// # Errors
/// Rejects a fallback list that does not open the deciding anchor's slot 255, and native sets
/// that cannot satisfy the canonical key/address/power constraints. An unusable candidate is
/// ordinary fallback, including a stale full-width height or malformed high record bits.
pub fn derive_signers(
    deciding_height: u64,
    snapshot: &StakingWords,
    min_total_stake: U256,
    fallback_hash: B256,
    fallback: &FallbackKeys,
) -> Result<Validators, ConsensusError> {
    let signers = SignerCache::default().derive(
        deciding_height,
        snapshot,
        min_total_stake,
        fallback_hash,
        fallback,
    )?;
    Ok(Rc::unwrap_or_clone(signers))
}

/// One range's last successful committee decision and its validated Comet representation.
#[derive(Default)]
pub struct SignerCache {
    previous: Option<Decided>,
}

struct Decided {
    /// The seat records, if the snapshot header let them decide.
    records: Option<Box<[[U256; 2]; RECORD_COUNT]>>,
    fallback: FallbackKeys,
    fallback_hash: B256,
    members: Vec<(ConsensusKey, u64)>,
    validators: Rc<Validators>,
}

impl SignerCache {
    /// Check the fallback commitment and decide the signing set.
    ///
    /// The snapshot header, the records it admits and the fallback keys fix the decision, so
    /// unchanged ones keep the last set. Only the ordered keys and powers determine the native
    /// validators, regardless of source.
    ///
    /// # Errors
    /// Returns the same fallback and native validator errors as [`derive_signers`].
    pub fn derive(
        &mut self,
        deciding_height: u64,
        snapshot: &StakingWords,
        min_total_stake: U256,
        fallback_hash: B256,
        fallback: &FallbackKeys,
    ) -> Result<Rc<Validators>, ConsensusError> {
        let records = needs_records(
            deciding_height,
            snapshot.snapshot_height,
            snapshot.total_stake,
            min_total_stake,
        )
        .then_some(&snapshot.records);
        let previous = self.previous.as_ref();
        let known = previous
            .is_some_and(|last| last.fallback_hash == fallback_hash && last.fallback == *fallback);
        if let Some(previous) = previous
            && known
            && previous.records.as_deref() == records
        {
            return Ok(Rc::clone(&previous.validators));
        }
        if !known && fallback.hash() != fallback_hash {
            return Err(ConsensusError::FallbackHash);
        }
        let members = decide(deciding_height, snapshot, min_total_stake, fallback).members;
        let validators = match previous {
            Some(previous) if previous.members == members => Rc::clone(&previous.validators),
            _ => {
                Rc::new(Validators::from_members(&members).map_err(|_| ConsensusError::Validators)?)
            }
        };
        self.previous = Some(Decided {
            records: records.map(|records| Box::new(*records)),
            fallback: fallback.clone(),
            fallback_hash,
            members,
            validators: Rc::clone(&validators),
        });
        Ok(validators)
    }
}

#[cfg(test)]
mod tests;
