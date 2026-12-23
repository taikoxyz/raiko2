//! A witness is a graph, even when all storage roots are distinct. Cache immutable
//! nodes by digest and follow only the requested key. A writer gets a private
//! multiproof so `CachedTrie` can mutate it without changing any other account.

use alloy_primitives::{B256, Bytes, map::B256Map};
use alloy_rlp::{Decodable, Error};
use alloy_trie::{
    EMPTY_ROOT_HASH, Nibbles,
    nodes::{BranchNode, RlpNode, TrieNode},
};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

#[cfg(feature = "mpt-metrics")]
use crate::mpt_metrics::{MptMaterializationMetrics, MptReadMetrics};

#[derive(Debug, Clone, Default)]
pub(super) struct TriePaths {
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

impl TriePaths {
    pub(super) fn read<T: Decodable>(
        &mut self,
        root: B256,
        key: B256,
        source: &B256Map<Bytes>,
    ) -> alloy_rlp::Result<Option<T>> {
        self.read_roots.insert(root);
        #[cfg(feature = "mpt-metrics")]
        {
            self.materialization.operations = self.read_roots.len() as u64;
            self.reads.operations += 1;
        }
        self.walk(root, key, source, None)
    }

    /// Collect the nodes that updating each `(key, delete)` needs.
    pub(super) fn collect(
        &mut self,
        root: B256,
        keys: impl IntoIterator<Item = (B256, bool)>,
        source: &B256Map<Bytes>,
    ) -> alloy_rlp::Result<B256Map<Bytes>> {
        let mut proof = B256Map::default();
        for (key, delete) in keys {
            let update = Update {
                proof: &mut proof,
                delete,
            };
            self.walk::<Bytes>(root, key, source, Some(update))?;
        }
        Ok(proof)
    }

    fn walk<T: Decodable>(
        &mut self,
        root: B256,
        key: B256,
        source: &B256Map<Bytes>,
        mut update: Option<Update<'_>>,
    ) -> alloy_rlp::Result<Option<T>> {
        if root == EMPTY_ROOT_HASH {
            #[cfg(feature = "mpt-metrics")]
            if update.is_none() {
                self.reads.node_visits += 1;
                self.reads.visited_nodes.null += 1;
            }
            return Ok(None);
        }

        let mut path = Nibbles::unpack(key);
        let mut next = RlpNode::word_rlp(&root);
        let mut expect_branch = false;
        loop {
            let inline;
            let node: &TrieNode = if let Some(hash) = next.as_hash() {
                // The index contains only keccak256(bytes) -> bytes entries from
                // this witness or from a completed local state transition.
                let bytes = source
                    .get(&hash)
                    .ok_or(Error::Custom("missing trie path in witness"))?;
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
                TrieNode::EmptyRoot => return Err(Error::Custom("empty trie child")),
                TrieNode::Leaf(leaf) => {
                    return if path == leaf.key && update.is_none() {
                        alloy_rlp::decode_exact(&leaf.value).map(Some)
                    } else {
                        Ok(None)
                    };
                }
                TrieNode::Extension(extension) => {
                    if extension.key.is_empty() {
                        return Err(Error::Custom("empty trie extension"));
                    }
                    if !path.starts_with(&extension.key) {
                        return Ok(None);
                    }
                    path = path.slice(extension.key.len()..);
                    expect_branch = true;
                    extension.child.clone()
                }
                TrieNode::Branch(branch) => {
                    let digit = path.first().ok_or(Error::Custom("trie path too long"))?;
                    path = path.slice(1..);
                    let Some(child) = branch_child(branch, digit, source, update.as_mut())? else {
                        return Ok(None);
                    };
                    child
                }
            };
            // A child is either a short embedded list or an RLP string of 32 bytes.
            if next.len() >= 32 && !(next.is_hash() && next[0] == alloy_rlp::EMPTY_STRING_CODE + 32)
            {
                return Err(Error::Custom("invalid trie child reference"));
            }
        }
    }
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
