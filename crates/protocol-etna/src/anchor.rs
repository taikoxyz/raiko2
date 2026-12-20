//! Strict anchor Inbox account witnesses, verified with the existing ordered MPT verifier.

use alloc::vec::Vec;
use alloy_consensus::TrieAccount;
use alloy_primitives::{Address, B256, Bytes, U256, keccak256};
use alloy_rlp::{Decodable, Header};
use alloy_trie::{EMPTY_ROOT_HASH, Nibbles, proof::verify_proof};

const GENERATION: u64 = 251;
const CHECKPOINT: u64 = 253;
const FALLBACK_KEYS_HASH: u64 = 255;
const MIN_TOTAL_STAKE: u64 = 256;
const RULES_SCHEDULE: u64 = 260;

/// Generation and deployment configuration at Q, before the generation mapping proofs.
pub const REFERENCE_INBOX_SLOTS: [u64; 2] = [GENERATION, 252];

/// Governance inputs used even for a parent-only anchor.
pub const COMMITTEE_INBOX_SLOTS: [u64; 2] = [FALLBACK_KEYS_HASH, MIN_TOTAL_STAKE];

/// Acceptance checks read generation, checkpoint height and rules from an ordinary anchor.
pub const CONTEXT_INBOX_SLOTS: [u64; 3] = [GENERATION, CHECKPOINT, RULES_SCHEDULE];

/// Required anchor Inbox slots, in their committed wire order.
pub const ANCHOR_INBOX_SLOTS: [u64; 6] = [
    GENERATION,
    CHECKPOINT,
    CHECKPOINT + 1,
    FALLBACK_KEYS_HASH,
    MIN_TOTAL_STAKE,
    RULES_SCHEDULE,
];

/// A carried anchor does not satisfy the canonical `AccountWitness` layout.
#[derive(Debug, thiserror::Error)]
pub enum AnchorWitnessError {
    /// Noncanonical RLP, fixed-length fields, integers, or list shape.
    #[error("invalid anchor Inbox witness encoding: {0}")]
    Encoding(#[from] alloy_rlp::Error),
    /// Wrong address, field/slot count, or storage order.
    #[error("invalid anchor Inbox witness shape or address")]
    Shape,
    /// Account fields or storage words do not match the exact ordered authenticated path.
    #[error("invalid anchor Inbox witness MPT proof")]
    Proof,
}

/// Verifies the exact seven-field account and six ordered storage openings under an anchor.
///
/// # Errors
/// Rejects malformed original RLP, another account, omitted/extra/reordered slots, mismatched
/// account fields/values and nonminimal, missing, reordered or extra MPT path nodes.
pub fn verify_anchor_inbox_witness(
    raw: &[u8],
    inbox: Address,
    state_root: B256,
) -> Result<[U256; ANCHOR_INBOX_SLOTS.len()], AnchorWitnessError> {
    let mut outer = raw;
    let mut fields = Header::decode_bytes(&mut outer, true)?;
    if !outer.is_empty() || Address::decode(&mut fields)? != inbox {
        return Err(AnchorWitnessError::Shape);
    }
    let account = TrieAccount {
        nonce: u64::decode(&mut fields)?,
        balance: U256::decode(&mut fields)?,
        storage_root: B256::decode(&mut fields)?,
        code_hash: B256::decode(&mut fields)?,
    };
    let account_proof = decode_path(&mut fields)?;
    verify_path(
        state_root,
        keccak256(inbox),
        Some(alloy_rlp::encode(account)),
        &account_proof,
    )?;
    let mut slots = Header::decode_bytes(&mut fields, true)?;
    if !fields.is_empty() {
        return Err(AnchorWitnessError::Shape);
    }
    let mut values = [U256::ZERO; ANCHOR_INBOX_SLOTS.len()];
    for (index, expected) in ANCHOR_INBOX_SLOTS.into_iter().enumerate() {
        let mut entry = Header::decode_bytes(&mut slots, true)?;
        let slot = B256::decode(&mut entry)?;
        if slot != B256::from(U256::from(expected)) {
            return Err(AnchorWitnessError::Shape);
        }
        let value = U256::decode(&mut entry)?;
        let proof = decode_path(&mut entry)?;
        if !entry.is_empty() {
            return Err(AnchorWitnessError::Shape);
        }
        let expected_value = (!value.is_zero()).then(|| alloy_rlp::encode(value));
        verify_path(
            account.storage_root,
            keccak256(slot),
            expected_value,
            &proof,
        )?;
        values[index] = value;
    }
    if !slots.is_empty() {
        return Err(AnchorWitnessError::Shape);
    }
    Ok(values)
}

fn decode_path(fields: &mut &[u8]) -> Result<Vec<Bytes>, AnchorWitnessError> {
    let mut items = Header::decode_bytes(fields, true)?;
    let mut nodes = Vec::new();
    while !items.is_empty() {
        // A 64-nibble hashed key has at most 65 nodes on its ordered path.
        if nodes.len() == 65 {
            return Err(AnchorWitnessError::Proof);
        }
        let node = Header::decode_bytes(&mut items, false)?;
        nodes.push(Bytes::copy_from_slice(node));
    }
    Ok(nodes)
}

pub(crate) fn verify_path(
    root: B256,
    key: B256,
    value: Option<Vec<u8>>,
    nodes: &[Bytes],
) -> Result<(), AnchorWitnessError> {
    // The upstream verifier special-cases an empty first node; it must not hide extra nodes.
    if root == EMPTY_ROOT_HASH {
        return if value.is_none() && (nodes.is_empty() || nodes == [Bytes::from_static(&[0x80])]) {
            Ok(())
        } else {
            Err(AnchorWitnessError::Proof)
        };
    }
    // History openings can also arrive directly as byte arrays, outside decode_path.
    for node in nodes {
        let mut cursor = node.as_ref();
        Header::decode_raw(&mut cursor)?;
        if !cursor.is_empty() {
            return Err(AnchorWitnessError::Proof);
        }
    }
    let path = Nibbles::unpack(key);
    let absent = value.is_none();
    verify_proof(root, path, value, nodes).map_err(|_| AnchorWitnessError::Proof)?;
    // A mismatching extension proves absence immediately. Do not accept its unused descendants
    // merely because they continue to hash correctly: ENC-A-26a requires the exact path.
    if absent
        && !nodes.is_empty()
        && verify_proof(root, path, None, &nodes[..nodes.len() - 1]).is_ok()
    {
        return Err(AnchorWitnessError::Proof);
    }
    Ok(())
}
