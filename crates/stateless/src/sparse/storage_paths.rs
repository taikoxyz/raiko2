//! A witness is a graph, even when all storage roots are distinct. Follow only the
//! requested key through the encoded nodes. A writer opens nodes the same way and never
//! changes them, so accounts can share them.
//!
//! The source maps `keccak256(node)` to the node, for the nodes of this witness and of
//! completed local state transitions. The root therefore authenticates every node on a
//! path, and the walk checks only what it needs to follow the key.

#[cfg(feature = "mpt-metrics")]
use alloy_primitives::map::B256Map;
use alloy_primitives::{B256, Bytes, U256};
use alloy_rlp::{Decodable, EMPTY_STRING_CODE, Error, Header};
use alloy_trie::{
    EMPTY_ROOT_HASH, Nibbles,
    nodes::{ExtensionNode, LeafNode},
};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "mpt-metrics")]
use crate::mpt_metrics::{MptHashMetrics, MptMaterializationMetrics, MptReadMetrics};

/// Trie nodes by their Keccak hash.
///
/// The low bits of a hash select a chain of entries. A prover or a user can choose nodes that share
/// these bits, so a chain has a limit and an ordered map holds the rest.
#[derive(Debug, Clone, Default)]
pub(super) struct NodeIndex {
    /// The position after the first entry of each chain, or zero.
    chains: Vec<u32>,
    entries: Vec<Entry>,
    rest: BTreeMap<B256, Bytes>,
    /// The number of `entries` that came from the witness.
    witness_len: usize,
}

#[derive(Debug, Clone)]
struct Entry {
    hash: [u64; 4],
    node: Bytes,
    /// The position after the next entry of the chain, or zero.
    next: u32,
    /// The entries of the chain from this one on.
    chain_len: u32,
}

pub(super) const MAX_CHAIN_LEN: u32 = 8;

// An entry takes 72 bytes, so memory runs out long before a position reaches `2^32`.
#[allow(clippy::cast_possible_truncation)]
impl NodeIndex {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            chains: vec![0; capacity.next_power_of_two()],
            entries: Vec::with_capacity(capacity),
            rest: BTreeMap::new(),
            witness_len: 0,
        }
    }

    /// Everything so far came from the witness. Later nodes are results of transitions.
    pub(super) const fn end_witness(&mut self) {
        self.witness_len = self.entries.len();
    }

    pub(super) fn get(&self, hash: &B256) -> Option<&Bytes> {
        self.find(hash).map(|(_, node)| node)
    }

    /// The newest node with this hash, and whether the witness must hold it. That is certain only
    /// for a node in a chain.
    #[inline]
    fn find(&self, hash: &B256) -> Option<(bool, &Bytes)> {
        let words = words(hash);
        let mut at = self.chains.get(self.chain(words)).copied().unwrap_or(0);
        while let Some(entry) = self.entries.get((at as usize).wrapping_sub(1)) {
            if is_equal(entry.hash, words) {
                return Some((at as usize <= self.witness_len, &entry.node));
            }
            at = entry.next;
        }
        if self.rest.is_empty() {
            return None;
        }
        self.rest.get(hash).map(|node| (true, node))
    }

    #[inline]
    pub(super) fn insert(&mut self, hash: B256, node: Bytes) {
        if self.entries.len() == self.chains.len() {
            self.grow();
        }
        let words = words(&hash);
        let (next, chain_len) = self.link(words);
        if chain_len > MAX_CHAIN_LEN {
            self.rest.insert(hash, node);
            return;
        }
        self.entries.push(Entry {
            hash: words,
            node,
            next,
            chain_len,
        });
        let chain = self.chain(words);
        self.chains[chain] = self.entries.len() as u32;
    }

    const fn chain(&self, words: [u64; 4]) -> usize {
        words[0] as usize & self.chains.len().wrapping_sub(1)
    }

    /// The next entry and the chain length for a new first entry.
    fn link(&self, words: [u64; 4]) -> (u32, u32) {
        let next = self.chains[self.chain(words)];
        let len = self
            .entries
            .get((next as usize).wrapping_sub(1))
            .map_or(0, |entry| entry.chain_len);
        (next, len + 1)
    }

    /// Doubles the chains. A longer hash prefix splits each one, so none exceeds its limit.
    #[cold]
    fn grow(&mut self) {
        self.chains = vec![0; (2 * self.chains.len()).max(16)];
        for at in 0..self.entries.len() {
            let words = self.entries[at].hash;
            let (next, chain_len) = self.link(words);
            let entry = &mut self.entries[at];
            (entry.next, entry.chain_len) = (next, chain_len);
            let chain = self.chain(words);
            self.chains[chain] = at as u32 + 1;
        }
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = (B256, &Bytes)> {
        self.entries
            .iter()
            .map(|entry| {
                let mut hash = B256::ZERO;
                for (bytes, word) in hash.as_chunks_mut::<8>().0.iter_mut().zip(entry.hash) {
                    *bytes = word.to_le_bytes();
                }
                (hash, &entry.node)
            })
            .chain(self.rest.iter().map(|(hash, node)| (*hash, node)))
    }
}

impl Extend<(B256, Bytes)> for NodeIndex {
    fn extend<I: IntoIterator<Item = (B256, Bytes)>>(&mut self, nodes: I) {
        for (hash, node) in nodes {
            self.insert(hash, node);
        }
    }
}

impl FromIterator<(B256, Bytes)> for NodeIndex {
    fn from_iter<I: IntoIterator<Item = (B256, Bytes)>>(nodes: I) -> Self {
        let nodes = nodes.into_iter();
        let mut index = Self::with_capacity(nodes.size_hint().0);
        index.extend(nodes);
        index
    }
}

/// The words of `hash`. Its copy is aligned, so each word takes one load.
#[inline]
fn words(hash: &B256) -> [u64; 4] {
    #[repr(align(8))]
    struct Aligned([u8; 32]);

    let aligned = Aligned(hash.0);
    let (words, _) = aligned.0.as_chunks::<8>();
    std::array::from_fn(|i| u64::from_le_bytes(words[i]))
}

/// Compares without a call to `memcmp`.
#[inline]
const fn is_equal(a: [u64; 4], b: [u64; 4]) -> bool {
    (a[0] ^ b[0]) | (a[1] ^ b[1]) | (a[2] ^ b[2]) | (a[3] ^ b[3]) == 0
}

pub(super) const KEY_NIBBLES: usize = 64;
pub(super) const HASH_CODE: u8 = EMPTY_STRING_CODE + 32;

/// Records the visited nodes for host-side analysis. A zkVM guest leaves both sets empty.
#[derive(Debug, Clone, Default)]
pub(super) struct TriePaths {
    /// The visited nodes that the witness must hold.
    pub(super) nodes: BTreeSet<B256>,
    pub(super) read_roots: BTreeSet<B256>,
    #[cfg(feature = "mpt-metrics")]
    pub(super) materialization: MptMaterializationMetrics,
    #[cfg(feature = "mpt-metrics")]
    pub(super) reads: MptReadMetrics,
    #[cfg(feature = "mpt-metrics")]
    pub(super) hashes: MptHashMetrics,
    /// Every node opened since a caller last took them.
    #[cfg(feature = "mpt-metrics")]
    pub(super) opened: B256Map<Bytes>,
}

/// Fixed keys of one storage trie that a range reads at root after root.
///
/// Two roots share the nodes of every subtree that did not change, so a read only walks the
/// others.
#[derive(Debug, Clone)]
pub(crate) struct RepeatedReads {
    /// In order, each with the position of its value.
    keys: Vec<(B256, usize)>,
    values: Vec<U256>,
    /// The root of `values`.
    root: Option<B256>,
}

impl RepeatedReads {
    pub(crate) fn new(keys: impl IntoIterator<Item = B256>) -> Self {
        let mut keys = keys.into_iter().zip(0..).collect::<Vec<_>>();
        keys.sort_unstable();
        Self {
            values: vec![U256::ZERO; keys.len()],
            keys,
            root: None,
        }
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

impl TriePaths {
    pub(super) fn read<T: Decodable>(
        &mut self,
        root: B256,
        key: B256,
        source: &NodeIndex,
    ) -> alloy_rlp::Result<Option<T>> {
        if !cfg!(target_os = "zkvm") {
            self.read_roots.insert(root);
        }
        #[cfg(feature = "mpt-metrics")]
        {
            self.materialization.operations = self.read_roots.len() as u64;
            self.reads.operations += 1;
        }
        if root == EMPTY_ROOT_HASH {
            #[cfg(feature = "mpt-metrics")]
            {
                self.reads.node_visits += 1;
                self.reads.visited_nodes.null += 1;
            }
            return Ok(None);
        }
        let node = self.open(&root, source)?;
        self.walk(node, 0, key, source)
    }

    /// The value of each key in `reads` below `root`. An error names its key.
    pub(super) fn read_again<'a>(
        &mut self,
        root: B256,
        reads: &'a mut RepeatedReads,
        source: &NodeIndex,
    ) -> Result<&'a [U256], (B256, Error)> {
        let Some(&(first, _)) = reads.keys.first() else {
            return Ok(&[]);
        };
        if !cfg!(target_os = "zkvm") {
            self.read_roots.insert(root);
        }
        #[cfg(feature = "mpt-metrics")]
        {
            self.materialization.operations = self.read_roots.len() as u64;
            self.reads.operations += reads.keys.len() as u64;
        }
        // An error leaves values of both roots behind.
        let previous = reads.root.take();
        if previous != Some(root) {
            let mut open = |root: B256| match root {
                EMPTY_ROOT_HASH => Ok(None),
                root => self.open(&root, source).map(Some),
            };
            let previous = previous.and_then(|root| open(root).ok().flatten());
            let node = open(root).map_err(|err| (first, err))?;
            self.read_changes(previous, node, 0, &reads.keys, source, &mut reads.values)?;
        }
        reads.root = Some(root);
        Ok(&reads.values)
    }

    /// Update the values of `keys`, which all lead to `node` at `depth`. The values belong to
    /// `previous`, if it is known.
    fn read_changes<'a>(
        &mut self,
        previous: Option<&'a [u8]>,
        node: Option<&'a [u8]>,
        depth: usize,
        keys: &[(B256, usize)],
        source: &'a NodeIndex,
        values: &mut [U256],
    ) -> Result<(), (B256, Error)> {
        let children = match node {
            Some(node) if keys.len() > 1 && depth < KEY_NIBBLES => {
                branch(node).map_err(|err| (keys[0].0, err))?
            }
            _ => None,
        };
        let Some(children) = children else {
            for &(key, at) in keys {
                values[at] = match node {
                    Some(node) => self.walk(node, depth, key, source),
                    None => Ok(None),
                }
                .map_err(|err| (key, err))?
                .unwrap_or_default();
            }
            return Ok(());
        };
        #[cfg(feature = "mpt-metrics")]
        {
            self.reads.node_visits += 1;
            self.reads.visited_nodes.branch += 1;
        }
        let previous = previous.and_then(|node| branch(node).ok().flatten());
        for keys in keys.chunk_by(|a, b| nibble(&a.0, depth) == nibble(&b.0, depth)) {
            let digit = usize::from(nibble(&keys[0].0, depth));
            let child = children[digit];
            let previous = previous.map(|children| children[digit]);
            if previous == Some(child) {
                continue;
            }
            let previous = previous
                .filter(|_| keys.len() > 1)
                .and_then(|child| self.follow(child, source).ok().flatten());
            let node = self.follow(child, source).map_err(|err| (keys[0].0, err))?;
            self.read_changes(previous, node, depth + 1, keys, source, values)?;
        }
        Ok(())
    }

    /// Read `key` below `node`, which its first `depth` nibbles lead to.
    fn walk<'a, T: Decodable>(
        &mut self,
        mut node: &'a [u8],
        mut depth: usize,
        key: B256,
        source: &'a NodeIndex,
    ) -> alloy_rlp::Result<Option<T>> {
        let path = Nibbles::unpack(key);
        loop {
            #[cfg(feature = "mpt-metrics")]
            {
                self.reads.node_visits += 1;
                self.reads
                    .visited_nodes
                    .record_node(&alloy_rlp::decode_exact(node)?);
            }
            let items = list_payload(node)?;
            let second_at = item_len(items, 0)?;
            let third_at = second_at + item_len(items, second_at)?;
            let first = items.get(..second_at).ok_or(Error::InputTooShort)?;
            let child = if third_at >= items.len() {
                let second = items.get(second_at..third_at).ok_or(Error::InputTooShort)?;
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
                    if depth != path.len() {
                        return Ok(None);
                    }
                    let value = Header::decode_bytes(&mut &*second, false)?;
                    return alloy_rlp::decode_exact(value).map(Some);
                }
                second
            } else {
                let digit = path.get(depth).ok_or(Error::Custom("trie path too long"))?;
                depth += 1;
                let mut at = 0;
                for _ in 0..digit {
                    at += item_len(items, at)?;
                }
                let end = at + item_len(items, at)?;
                items.get(at..end).ok_or(Error::InputTooShort)?
            };
            node = match self.follow(child, source)? {
                Some(node) => node,
                None => return Ok(None),
            };
        }
    }

    /// Resolve a child reference to its node. An empty child has none.
    pub(super) fn follow<'a>(
        &mut self,
        child: &'a [u8],
        source: &'a NodeIndex,
    ) -> alloy_rlp::Result<Option<&'a [u8]>> {
        if let Some(hash) = child_hash(child) {
            return self.open(hash, source).map(Some);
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

    pub(super) fn open<'a>(
        &mut self,
        hash: &B256,
        source: &'a NodeIndex,
    ) -> alloy_rlp::Result<&'a [u8]> {
        let (from_witness, node) = source
            .find(hash)
            .ok_or(Error::Custom("missing trie path in witness"))?;
        #[cfg(feature = "mpt-metrics")]
        self.opened.insert(*hash, node.clone());
        if !cfg!(target_os = "zkvm") && from_witness && self.nodes.insert(*hash) {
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

/// The payload of `node`, which is one RLP list.
#[inline]
pub(super) fn list_payload(node: &[u8]) -> alloy_rlp::Result<&[u8]> {
    // Almost every branch has a payload of 256 bytes or more, with a length of two bytes.
    if let Some((&[0xf9, high, low], payload)) = node.split_first_chunk()
        && high != 0
        && payload.len() == usize::from(high) << 8 | usize::from(low)
    {
        return Ok(payload);
    }
    let mut rest = node;
    let payload = Header::decode_bytes(&mut rest, true)?;
    if !rest.is_empty() {
        return Err(Error::Custom("trie node with trailing bytes"));
    }
    Ok(payload)
}

/// The encoded children of `node`, or `None` if it is a leaf or an extension.
pub(super) fn branch(node: &[u8]) -> alloy_rlp::Result<Option<[&[u8]; 16]>> {
    let mut items = list_payload(node)?;
    let first = split_item(&mut items)?;
    let second = split_item(&mut items)?;
    if items.is_empty() {
        return Ok(None);
    }
    let mut children = [first; 16];
    children[1] = second;
    for child in &mut children[2..] {
        *child = split_item(&mut items)?;
    }
    Ok(Some(children))
}

pub(super) fn nibble(key: &B256, at: usize) -> u8 {
    if at.is_multiple_of(2) {
        key[at / 2] >> 4
    } else {
        key[at / 2] & 0x0f
    }
}

/// Split the next RLP item off the list payload, with its header.
#[inline]
pub(super) fn split_item<'a>(items: &mut &'a [u8]) -> alloy_rlp::Result<&'a [u8]> {
    let len = item_len(items, 0)?;
    let (item, rest) = items.split_at_checked(len).ok_or(Error::InputTooShort)?;
    *items = rest;
    Ok(item)
}

/// The length of the RLP item at `at` in the list payload, with its header. The item can end after
/// the payload.
#[allow(clippy::inline_always)]
#[inline(always)]
fn item_len(items: &[u8], at: usize) -> alloy_rlp::Result<usize> {
    match items.get(at) {
        // Almost every branch child is a hash or empty.
        Some(&HASH_CODE) => Ok(33),
        Some(&EMPTY_STRING_CODE) => Ok(1),
        _ => other_item_len(items, at),
    }
}

#[cold]
#[inline(never)]
fn other_item_len(items: &[u8], at: usize) -> alloy_rlp::Result<usize> {
    let item = items.get(at..).ok_or(Error::InputTooShort)?;
    let mut payload = item;
    let header = Header::decode(&mut payload)?;
    Ok(item.len() - payload.len() + header.payload_length)
}

pub(super) fn child_hash(child: &[u8]) -> Option<&B256> {
    let hash = child.strip_prefix(&[HASH_CODE])?;
    hash.try_into().ok()
}
