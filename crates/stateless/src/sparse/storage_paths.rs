//! A witness is a graph, even when all storage roots are distinct. Follow only the
//! requested key through the encoded nodes. A writer gets a private multiproof so
//! `CachedTrie` can mutate it without changing any other account.
//!
//! The source maps `keccak256(node)` to the node, for the nodes of this witness and of
//! completed local state transitions. The root therefore authenticates every node on a
//! path, and the walk checks only what it needs to follow the key.

use alloy_primitives::{B256, Bytes, U256, map::B256Map};
use alloy_rlp::{Decodable, EMPTY_STRING_CODE, Error, Header};
use alloy_trie::{
    EMPTY_ROOT_HASH, Nibbles,
    nodes::{ExtensionNode, LeafNode},
};
use std::collections::BTreeSet;

#[cfg(feature = "mpt-metrics")]
use crate::mpt_metrics::{MptMaterializationMetrics, MptReadMetrics};

const HASH_CODE: u8 = EMPTY_STRING_CODE + 32;

/// Records the visited nodes for host-side analysis. A zkVM guest leaves both sets empty.
#[derive(Debug, Clone, Default)]
pub(super) struct TriePaths {
    pub(super) nodes: BTreeSet<B256>,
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

/// The encoded children of the top two branch levels, for one batch of reads from one root.
/// A read fills a row when it walks through that branch, so the root authenticates every
/// child in it. Updates must not use it, because their proof needs every node on the path.
#[derive(Default)]
struct TopBranches<'a> {
    root: Option<[&'a [u8]; 16]>,
    children: [Option<[&'a [u8]; 16]>; 16],
}

impl<'a> TopBranches<'a> {
    /// The deepest known child on the path of `key`, and its depth.
    fn resume(&self, key: &B256) -> Option<(usize, &'a [u8])> {
        let (first, second) = (usize::from(key[0] >> 4), usize::from(key[0] & 0x0f));
        let root = self.root.as_ref()?;
        Some(match &self.children[first] {
            Some(row) => (2, row[second]),
            None => (1, root[first]),
        })
    }

    /// The row for a branch at `depth` on the path of `key`.
    fn row(&mut self, key: &B256, depth: usize) -> Option<&mut Option<[&'a [u8]; 16]>> {
        match depth {
            0 => Some(&mut self.root),
            1 => Some(&mut self.children[usize::from(key[0] >> 4)]),
            _ => None,
        }
    }
}

impl TriePaths {
    pub(super) fn read<T: Decodable>(
        &mut self,
        root: B256,
        key: B256,
        source: &B256Map<Bytes>,
    ) -> alloy_rlp::Result<Option<T>> {
        if !cfg!(target_os = "zkvm") {
            self.read_roots.insert(root);
        }
        #[cfg(feature = "mpt-metrics")]
        {
            self.materialization.operations = self.read_roots.len() as u64;
            self.reads.operations += 1;
        }
        self.walk(root, key, source, None, None)
    }

    /// Read `slots` in order and share the top branches between them. An error names its slot.
    pub(super) fn read_batch(
        &mut self,
        root: B256,
        slots: impl Iterator<Item = B256>,
        source: &B256Map<Bytes>,
    ) -> Result<Vec<U256>, (B256, Error)> {
        let mut top = (slots.size_hint().0 > 1).then(TopBranches::default);
        if !cfg!(target_os = "zkvm") {
            self.read_roots.insert(root);
        }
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
                self.walk(root, slot, source, None, top.as_mut())
                    .map(Option::unwrap_or_default)
                    .map_err(|err| (slot, err))
            })
            .collect()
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
            self.walk::<Bytes>(root, key, source, Some(update), None)?;
        }
        Ok(proof)
    }

    fn walk<'a, T: Decodable>(
        &mut self,
        root: B256,
        key: B256,
        source: &'a B256Map<Bytes>,
        mut update: Option<Update<'_>>,
        mut top: Option<&mut TopBranches<'a>>,
    ) -> alloy_rlp::Result<Option<T>> {
        if root == EMPTY_ROOT_HASH {
            #[cfg(feature = "mpt-metrics")]
            if update.is_none() {
                self.reads.node_visits += 1;
                self.reads.visited_nodes.null += 1;
            }
            return Ok(None);
        }

        let path = Nibbles::unpack(key);
        let (mut depth, start) = match top.as_ref().and_then(|top| top.resume(&key)) {
            Some((depth, child)) => (depth, self.follow(child, source, update.as_mut())?),
            None => (0, Some(self.open(&root, source, update.as_mut())?)),
        };
        let Some(mut node) = start else {
            return Ok(None);
        };
        loop {
            #[cfg(feature = "mpt-metrics")]
            if update.is_none() {
                self.reads.node_visits += 1;
                self.reads
                    .visited_nodes
                    .record_node(&alloy_rlp::decode_exact(node)?);
            }
            let children = Header::decode_bytes(&mut &*node, true)?;
            let mut rest = children;
            let first = split_item(&mut rest)?;
            let second = split_item(&mut rest)?;
            let child = if rest.is_empty() {
                // A leaf or an extension starts with its compact path.
                let compact = Header::decode_bytes(&mut &*first, false)?;
                let (&flags, tail) = compact
                    .split_first()
                    .ok_or(Error::Custom("empty trie node path"))?;
                if flags & ExtensionNode::ODD_FLAG != 0 {
                    if path.get(depth) != Some(flags & 0x0f) {
                        return Ok(None);
                    }
                    depth += 1;
                }
                let tail = Nibbles::unpack(tail);
                if !path.slice(depth..).starts_with(&tail) {
                    return Ok(None);
                }
                depth += tail.len();
                if flags & LeafNode::EVEN_FLAG != 0 {
                    if depth != path.len() || update.is_some() {
                        return Ok(None);
                    }
                    let value = Header::decode_bytes(&mut &*second, false)?;
                    return alloy_rlp::decode_exact(value).map(Some);
                }
                second
            } else {
                let digit = path.get(depth).ok_or(Error::Custom("trie path too long"))?;
                let row = top.as_mut().and_then(|top| top.row(&key, depth));
                depth += 1;
                if let Some(write) = update.as_mut().filter(|write| write.delete) {
                    insert_children(write.proof, children, source)?;
                }
                if let Some(row) = row {
                    let mut all = [first; 16];
                    all[1] = second;
                    for child in &mut all[2..] {
                        *child = split_item(&mut rest)?;
                    }
                    row.insert(all)[usize::from(digit)]
                } else {
                    match digit {
                        0 => first,
                        1 => second,
                        _ => {
                            for _ in 2..digit {
                                split_item(&mut rest)?;
                            }
                            split_item(&mut rest)?
                        }
                    }
                }
            };
            node = match self.follow(child, source, update.as_mut())? {
                Some(node) => node,
                None => return Ok(None),
            };
        }
    }

    /// Resolve a child reference to its node. An empty child has none.
    fn follow<'a>(
        &mut self,
        child: &'a [u8],
        source: &'a B256Map<Bytes>,
        update: Option<&mut Update<'_>>,
    ) -> alloy_rlp::Result<Option<&'a [u8]>> {
        if let Some(hash) = child_hash(child) {
            return self.open(hash, source, update).map(Some);
        }
        if child == [EMPTY_STRING_CODE] {
            return Ok(None);
        }
        // A node of 32 bytes or more cannot be embedded in its parent.
        if child.len() >= 32 {
            return Err(Error::Custom("invalid trie child reference"));
        }
        #[cfg(feature = "mpt-metrics")]
        self.materialization
            .decoded_nodes
            .record_node(&alloy_rlp::decode_exact(child)?);
        Ok(Some(child))
    }

    fn open<'a>(
        &mut self,
        hash: &B256,
        source: &'a B256Map<Bytes>,
        update: Option<&mut Update<'_>>,
    ) -> alloy_rlp::Result<&'a [u8]> {
        let node = source
            .get(hash)
            .ok_or(Error::Custom("missing trie path in witness"))?;
        if let Some(write) = update {
            write.proof.insert(*hash, node.clone());
        }
        if !cfg!(target_os = "zkvm") && self.nodes.insert(*hash) {
            #[cfg(feature = "mpt-metrics")]
            {
                self.materialization.record_resolved_rlp(node.len());
                self.materialization
                    .decoded_nodes
                    .record_node(&alloy_rlp::decode_exact(node)?);
            }
        }
        Ok(node)
    }
}

/// Split the next RLP item off the list payload, with its header.
#[inline]
fn split_item<'a>(items: &mut &'a [u8]) -> alloy_rlp::Result<&'a [u8]> {
    let len = match items.first() {
        // Almost every branch child is a hash or empty.
        Some(&HASH_CODE) => 33,
        Some(&EMPTY_STRING_CODE) => 1,
        _ => {
            let mut payload = *items;
            let header = Header::decode(&mut payload)?;
            items.len() - payload.len() + header.payload_length
        }
    };
    let (item, rest) = items.split_at_checked(len).ok_or(Error::InputTooShort)?;
    *items = rest;
    Ok(item)
}

fn child_hash(child: &[u8]) -> Option<&B256> {
    let hash = child.strip_prefix(&[HASH_CODE])?;
    hash.try_into().ok()
}

/// A deletion can collapse a branch. Include its available children without
/// following them.
fn insert_children(
    proof: &mut B256Map<Bytes>,
    mut children: &[u8],
    source: &B256Map<Bytes>,
) -> alloy_rlp::Result<()> {
    for _ in 0..16 {
        if let Some(hash) = child_hash(split_item(&mut children)?)
            && let Some(node) = source.get(hash)
        {
            proof.insert(*hash, node.clone());
        }
    }
    Ok(())
}
