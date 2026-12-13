//! Strict anchor Inbox account witnesses, verified with the existing ordered MPT verifier.

use alloc::vec::Vec;
use alloy_consensus::TrieAccount;
use alloy_primitives::{Address, B256, Bytes, U256, keccak256};
use alloy_rlp::{Decodable, Header};
use alloy_trie::{EMPTY_ROOT_HASH, Nibbles, proof::verify_proof};
use etna_core::params::UINT48_MAX;

/// Required anchor Inbox slots, in their committed wire order.
pub const ANCHOR_INBOX_SLOTS: [u64; 7] = [268, 270, 271, 278, 279, 281, 293];

/// A carried anchor does not satisfy the canonical `AccountWitness` or queue relation.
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
    /// The packed head/tail or unchanged cursor is not canonical or ordered.
    #[error("noncanonical forced inclusion queue or cursor")]
    Queue,
    /// A pending queue entry requires FI semantics omitted by this `PoC`.
    #[error("pending forced inclusion queue entries are unsupported")]
    PendingQueue,
}

/// Verifies the exact seven-field account and seven ordered storage openings under an anchor.
///
/// # Errors
/// Rejects malformed original RLP, another account, omitted/extra/reordered slots, mismatched
/// account fields/values and nonminimal, missing, reordered or extra MPT path nodes.
pub fn verify_anchor_inbox_witness(
    raw: &[u8],
    inbox: Address,
    state_root: B256,
) -> Result<[U256; 7], AnchorWitnessError> {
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
    let mut values = [U256::ZERO; 7];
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

/// Checks that a canonical packed queue has no entry pending at the unchanged range cursor.
///
/// # Errors
/// Rejects non-uint48 cursors, high packed bits, head greater than tail, or tail after cursor.
pub fn verify_phase_one_queue(word: U256, cursor: U256) -> Result<(), AnchorWitnessError> {
    let mask = U256::from(UINT48_MAX);
    if !(word >> 96usize).is_zero() || cursor > mask {
        return Err(AnchorWitnessError::Queue);
    }
    let head = word & mask;
    let tail = word >> 48usize;
    if head > tail {
        return Err(AnchorWitnessError::Queue);
    }
    if tail > cursor {
        return Err(AnchorWitnessError::PendingQueue);
    }
    Ok(())
}
