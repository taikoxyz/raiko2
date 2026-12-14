//! Limit independent writes to a shared storage root to the paths being changed.
//! All node bytes come from the already hashed block witness. `CachedTrie` still
//! authenticates the structure and performs every mutation and root calculation.

use alloy_primitives::{B256, Bytes, U256, map::B256Map};
use alloy_trie::{
    Nibbles,
    nodes::{RlpNode, TrieNode},
};

/// Build the multiproof needed by one writer. A deletion can collapse a branch,
/// so include the immediate neighbour nodes, but never traverse their subtrees.
/// Embedded children cannot contain digest references (they are <32 bytes).
pub(super) fn collect(
    root: B256,
    slots: &[(B256, U256)],
    source: &B256Map<Bytes>,
) -> alloy_rlp::Result<B256Map<Bytes>> {
    let mut proof = B256Map::default();
    for (slot, value) in slots {
        let key = Nibbles::unpack(slot).to_vec();
        let mut path = key.as_slice();
        let mut hash = root;
        loop {
            let bytes = source.get(&hash).ok_or(alloy_rlp::Error::Custom(
                "missing storage update path in witness",
            ))?;
            proof.insert(hash, bytes.clone());
            let next = match alloy_rlp::decode_exact::<TrieNode>(bytes)? {
                TrieNode::EmptyRoot | TrieNode::Leaf(_) => break,
                TrieNode::Extension(extension) => {
                    let prefix = extension.key.to_vec();
                    if prefix.is_empty() {
                        return Err(alloy_rlp::Error::Custom("empty storage extension"));
                    }
                    let Some(tail) = path.strip_prefix(prefix.as_slice()) else {
                        break;
                    };
                    path = tail;
                    extension.child.as_hash()
                }
                TrieNode::Branch(branch) => {
                    let Some((&digit, tail)) = path.split_first() else {
                        return Err(alloy_rlp::Error::Custom("storage path too long"));
                    };
                    path = tail;
                    let mut selected = None;
                    for (index, child) in branch.as_ref().children() {
                        let Some(child) = child.and_then(RlpNode::as_hash) else {
                            continue;
                        };
                        if index == digit {
                            selected = Some(child);
                        } else if value.is_zero()
                            && let Some(sibling) = source.get(&child)
                        {
                            proof.insert(child, sibling.clone());
                        }
                    }
                    selected
                }
            };
            let Some(child) = next else { break };
            hash = child;
        }
    }
    Ok(proof)
}
