//! A witness is a graph, even when all storage roots are distinct. Cache immutable
//! nodes by digest and follow only the requested key. A writer gets a private
//! multiproof so `CachedTrie` can mutate it without changing any other account.

use alloy_primitives::{B256, Bytes, U256, map::B256Map};
use alloy_rlp::Error;
use alloy_trie::{
    EMPTY_ROOT_HASH, Nibbles,
    nodes::{BranchNode, RlpNode, TrieNode},
};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

#[cfg(feature = "mpt-metrics")]
use crate::mpt_metrics::{MptMaterializationMetrics, MptReadMetrics};

#[derive(Debug, Clone, Default)]
pub(super) struct StoragePaths {
    pub(super) nodes: BTreeMap<B256, Box<TrieNode>>,
    pub(super) read_roots: BTreeSet<B256>,
    #[cfg(feature = "mpt-metrics")]
    pub(super) materialization: MptMaterializationMetrics,
    #[cfg(feature = "mpt-metrics")]
    pub(super) reads: MptReadMetrics,
}

struct Update<'a> {
    proof: &'a mut B256Map<Bytes>,
    delete: bool,
}

/// A branch's 16 child references indexed by nibble. An empty row is still cold.
/// Only branches reached through the normal authenticated walk are installed.
#[derive(Default)]
struct BatchPrefixes {
    root: Vec<Option<RlpNode>>,
    children: [Vec<Option<RlpNode>>; 16],
}

impl BatchPrefixes {
    fn remember(&mut self, first: usize, remaining: usize, branch: &BranchNode) {
        let row = match remaining {
            64 => &mut self.root,
            63 if !self.root.is_empty() => &mut self.children[first],
            _ => return,
        };
        *row = branch
            .as_ref()
            .children()
            .map(|(_, child)| child.cloned())
            .collect();
    }
}

impl StoragePaths {
    pub(super) fn read(
        &mut self,
        root: B256,
        slot: B256,
        source: &B256Map<Bytes>,
    ) -> alloy_rlp::Result<U256> {
        self.read_roots.insert(root);
        #[cfg(feature = "mpt-metrics")]
        {
            self.materialization.operations = self.read_roots.len() as u64;
            self.reads.operations += 1;
        }
        self.walk(root, slot, source, None, None)
    }

    /// Keep prefixes private to this single root and witness. Never use them for writes.
    pub(super) fn read_batch(
        &mut self,
        root: B256,
        slots: impl Iterator<Item = B256>,
        source: &B256Map<Bytes>,
    ) -> Result<Vec<U256>, (B256, Error)> {
        let mut prefixes = (slots.size_hint().0 > 1).then(BatchPrefixes::default);
        self.read_roots.insert(root);
        #[cfg(feature = "mpt-metrics")]
        {
            self.materialization.operations = self.read_roots.len() as u64;
        }
        slots
            .map(|slot| {
                #[cfg(feature = "mpt-metrics")]
                {
                    self.reads.operations += 1;
                }
                self.walk(root, slot, source, None, prefixes.as_mut())
                    .map_err(|err| (slot, err))
            })
            .collect()
    }

    pub(super) fn collect(
        &mut self,
        root: B256,
        slots: &[(B256, U256)],
        source: &B256Map<Bytes>,
    ) -> alloy_rlp::Result<B256Map<Bytes>> {
        let mut proof = B256Map::default();
        for &(slot, value) in slots {
            let update = Update {
                proof: &mut proof,
                delete: value.is_zero(),
            };
            self.walk(root, slot, source, Some(update), None)?;
        }
        Ok(proof)
    }

    fn walk(
        &mut self,
        root: B256,
        slot: B256,
        source: &B256Map<Bytes>,
        mut update: Option<Update<'_>>,
        mut prefixes: Option<&mut BatchPrefixes>,
    ) -> alloy_rlp::Result<U256> {
        if root == EMPTY_ROOT_HASH {
            #[cfg(feature = "mpt-metrics")]
            if update.is_none() {
                self.reads.node_visits += 1;
                self.reads.visited_nodes.null += 1;
            }
            return Ok(U256::ZERO);
        }

        let mut path = Nibbles::unpack(slot);
        let first = usize::from(slot[0] >> 4);
        let mut next = if let Some(cache) = &prefixes
            && !cache.root.is_empty()
        {
            let children = &cache.children[first];
            let (skip, child) = if children.is_empty() {
                (1, &cache.root[first])
            } else {
                (2, &children[usize::from(slot[0] & 15)])
            };
            let Some(child) = child else {
                return Ok(U256::ZERO);
            };
            // Siblings are cached without following them. Validate this selected edge now.
            check_child(child)?;
            path = path.slice(skip..);
            child.clone()
        } else {
            RlpNode::word_rlp(&root)
        };
        let mut expect_branch = false;
        loop {
            let inline;
            let node: &TrieNode = if let Some(hash) = next.as_hash() {
                // The index contains only keccak256(bytes) -> bytes entries from
                // this witness or from a completed local state transition.
                let bytes = source
                    .get(&hash)
                    .ok_or(Error::Custom("missing storage path in witness"))?;
                if let Some(write) = &mut update {
                    write.proof.insert(hash, bytes.clone());
                }
                match self.nodes.entry(hash) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let node = alloy_rlp::decode_exact::<TrieNode>(bytes)?;
                        #[cfg(feature = "mpt-metrics")]
                        {
                            self.materialization.record_resolved_rlp(bytes.len());
                            self.materialization.decoded_nodes.record_node(&node);
                        }
                        entry.insert(Box::new(node))
                    }
                }
            } else {
                inline = alloy_rlp::decode_exact::<TrieNode>(&next)?;
                #[cfg(feature = "mpt-metrics")]
                self.materialization.decoded_nodes.record_node(&inline);
                &inline
            };
            if expect_branch && !matches!(node, TrieNode::Branch(_)) {
                return Err(Error::Custom("extension node with invalid child"));
            }
            #[cfg(feature = "mpt-metrics")]
            if update.is_none() {
                self.reads.node_visits += 1;
                self.reads.visited_nodes.record_node(node);
            }
            expect_branch = false;
            next = match node {
                TrieNode::EmptyRoot => return Err(Error::Custom("empty storage child")),
                TrieNode::Leaf(leaf) => {
                    return if path == leaf.key && update.is_none() {
                        alloy_rlp::decode_exact(&leaf.value)
                    } else {
                        Ok(U256::ZERO)
                    };
                }
                TrieNode::Extension(extension) => {
                    if extension.key.is_empty() {
                        return Err(Error::Custom("empty storage extension"));
                    }
                    if !path.starts_with(&extension.key) {
                        return Ok(U256::ZERO);
                    }
                    path = path.slice(extension.key.len()..);
                    expect_branch = true;
                    extension.child.clone()
                }
                TrieNode::Branch(branch) => {
                    let digit = path.first().ok_or(Error::Custom("storage path too long"))?;
                    let child = branch_child(branch, digit, source, update.as_mut())?;
                    if let Some(cache) = &mut prefixes {
                        cache.remember(first, path.len(), branch);
                    }
                    path = path.slice(1..);
                    let Some(child) = child else {
                        return Ok(U256::ZERO);
                    };
                    child
                }
            };
            check_child(&next)?;
        }
    }
}

/// A child is either a short embedded list or an RLP string of 32 bytes.
fn check_child(next: &RlpNode) -> alloy_rlp::Result<()> {
    if next.len() >= 32 && !(next.is_hash() && next[0] == alloy_rlp::EMPTY_STRING_CODE + 32) {
        return Err(Error::Custom("invalid storage child reference"));
    }
    Ok(())
}

/// A deletion can collapse a branch. Include available immediate siblings
/// without following their children.
fn branch_child(
    branch: &BranchNode,
    digit: u8,
    source: &B256Map<Bytes>,
    update: Option<&mut Update<'_>>,
) -> alloy_rlp::Result<Option<RlpNode>> {
    if branch.stack.len() < 2 {
        return Err(Error::Custom("branch node without two children"));
    }
    let mut deleting = update.filter(|write| write.delete);
    let mut selected = None;
    for (index, child) in branch.as_ref().children() {
        if index == digit {
            selected = child.cloned();
            if deleting.is_none() {
                break;
            }
        } else if let Some(write) = &mut deleting
            && let Some(hash) = child.and_then(RlpNode::as_hash)
            && let Some(bytes) = source.get(&hash)
        {
            write.proof.insert(hash, bytes.clone());
        }
    }
    Ok(selected)
}
