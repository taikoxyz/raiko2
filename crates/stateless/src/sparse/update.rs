//! Applies sorted writes to an encoded trie in one descent.
//!
//! A child that no write reaches stays the encoded reference from its parent. Only the nodes on
//! the written paths are opened, plus the last child of a branch that a deletion leaves with one.
//!
//! Every key has 64 nibbles, so each path in the trie is a range of nibbles of a full key. A
//! subtree keeps such a key, and its parent picks the start of the range when it encodes the
//! node. A split or a merge of paths therefore only changes the depth at which it is encoded.

use alloy_primitives::{B256, Bytes, keccak256, map::B256Map};
use alloy_rlp::{EMPTY_STRING_CODE, Encodable, Error, Header};
use alloy_trie::{
    EMPTY_ROOT_HASH,
    nodes::{ExtensionNode, LeafNode},
};

use super::storage_paths::{HASH_CODE, TriePaths, child_hash, split_item};

const KEY_NIBBLES: usize = 64;
const EMPTY_CHILD: &[u8] = &[EMPTY_STRING_CODE];

/// A key and the item for its leaf, or `None` to delete the key.
pub(super) type Write = (B256, Option<Vec<u8>>);

/// The RLP item that a leaf holds for `value`.
pub(super) fn leaf_item(value: impl Encodable) -> Vec<u8> {
    alloy_rlp::encode(alloy_rlp::encode(value).as_slice())
}

enum Node<'a> {
    Branch([&'a [u8]; 16]),
    Short(Short<'a>),
}

/// An existing node without a branch. The nibbles of `key` above the depth of the node lead to it.
enum Short<'a> {
    Empty,
    Leaf {
        key: B256,
        item: &'a [u8],
    },
    /// `child` is the branch at depth `end`.
    Extension {
        key: B256,
        end: usize,
        child: &'a [u8],
    },
}

/// The result of writing below some depth. The nibbles of `key` above that depth lead to it.
enum Subtree<'a> {
    Empty,
    Leaf {
        key: B256,
        item: &'a [u8],
    },
    /// The branch at depth `end`, behind an extension if the subtree starts higher.
    Branch {
        key: B256,
        end: usize,
        node: Reference<'a>,
    },
}

/// How a parent refers to a node: an item with its hash, or the node itself below 32 bytes.
enum Reference<'a> {
    Unchanged(&'a [u8]),
    New([u8; 33], usize),
}

impl Reference<'_> {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Unchanged(item) => item,
            Self::New(item, len) => &item[..*len],
        }
    }
}

impl<'a> From<Short<'a>> for Subtree<'a> {
    fn from(node: Short<'a>) -> Self {
        match node {
            Short::Empty => Self::Empty,
            Short::Leaf { key, item } => Self::Leaf { key, item },
            Short::Extension { key, end, child } => Self::Branch {
                key,
                end,
                node: Reference::Unchanged(child),
            },
        }
    }
}

pub(super) struct TrieUpdate<'a, 'p> {
    pub(super) paths: &'p mut TriePaths,
    pub(super) source: &'a B256Map<Bytes>,
    /// Receives each new node that is referenced by its hash, with that hash.
    pub(super) created: &'p mut Vec<(B256, Bytes)>,
}

impl<'a> TrieUpdate<'a, '_> {
    /// The root after `writes`, which are sorted by key and name each key once.
    pub(super) fn apply(mut self, root: B256, writes: &'a [Write]) -> alloy_rlp::Result<B256> {
        debug_assert!(writes.is_sorted_by(|a, b| a.0 < b.0));
        #[cfg(feature = "mpt-metrics")]
        {
            self.paths.hashes.operations += 1;
        }
        let subtree = if writes.is_empty() {
            return Ok(root);
        } else if root == EMPTY_ROOT_HASH {
            self.graft(Short::Empty, 0, writes)?
        } else {
            let node = self.paths.open(&root, self.source)?;
            self.write_node(node, 0, writes)?
        };
        if matches!(subtree, Subtree::Empty) {
            return Ok(EMPTY_ROOT_HASH);
        }
        // The paths below a root add up to 64 nibbles, so its node always has 32 bytes or more.
        child_hash(self.encode(&subtree, 0).as_slice())
            .copied()
            .ok_or(Error::Custom("short trie root"))
    }

    /// Applies `writes`, which all lead to the node at `depth`.
    fn write_node(
        &mut self,
        node: &'a [u8],
        depth: usize,
        writes: &'a [Write],
    ) -> alloy_rlp::Result<Subtree<'a>> {
        match decode_node(node, depth, &writes[0].0)? {
            Node::Branch(children) => self.write_branch(children, depth, writes),
            Node::Short(node) => self.graft(node, depth, writes),
        }
    }

    fn write_child(
        &mut self,
        child: &'a [u8],
        depth: usize,
        writes: &'a [Write],
    ) -> alloy_rlp::Result<Subtree<'a>> {
        match self.paths.follow(child, self.source)? {
            Some(node) => self.write_node(node, depth, writes),
            None => self.graft(Short::Empty, depth, writes),
        }
    }

    fn write_branch(
        &mut self,
        mut children: [&'a [u8]; 16],
        depth: usize,
        writes: &'a [Write],
    ) -> alloy_rlp::Result<Subtree<'a>> {
        let mut changed = Vec::new();
        for group in by_nibble(writes, depth) {
            let digit = nibble(&group[0].0, depth);
            let child = std::mem::replace(&mut children[usize::from(digit)], EMPTY_CHILD);
            changed.push((digit, self.write_child(child, depth + 1, group)?));
        }
        self.join(&writes[0].0, depth, children, changed)
    }

    /// Applies `writes` to a node that has no branch at `depth`. A new branch appears where the
    /// inserted keys part from each other or from the path of the node.
    fn graft(
        &mut self,
        mut node: Short<'a>,
        depth: usize,
        writes: &'a [Write],
    ) -> alloy_rlp::Result<Subtree<'a>> {
        if let Short::Leaf { key, .. } = &node
            && writes.binary_search_by(|write| write.0.cmp(key)).is_ok()
        {
            node = Short::Empty;
        }
        let mut inserts = writes
            .iter()
            .filter_map(|(key, item)| Some((key, item.as_deref()?)));
        let first = inserts.next();
        // The keys are sorted, so the first and the last one bound every shared prefix.
        let last = inserts.next_back().or(first);
        let (Some((first, item)), Some((last, _))) = (first, last) else {
            return match node {
                Short::Extension { key, end, child } => {
                    self.write_extension(key, end, child, writes)
                }
                node => Ok(node.into()),
            };
        };

        let fork = match &node {
            Short::Empty if first == last => {
                return Ok(Subtree::Leaf { key: *first, item });
            }
            Short::Empty => shared_nibbles(first, last),
            Short::Leaf { key, .. } => shared_nibbles(key, first).min(shared_nibbles(key, last)),
            Short::Extension { key, end, child } => {
                let fork = shared_nibbles(key, first).min(shared_nibbles(key, last));
                if fork >= *end {
                    return self.write_extension(*key, *end, child, writes);
                }
                fork
            }
        };
        debug_assert!((depth..KEY_NIBBLES).contains(&fork));

        let mut changed = Vec::new();
        for group in by_nibble(below(writes, first, fork), fork) {
            let digit = nibble(&group[0].0, fork);
            let old = match &node {
                Short::Leaf { key, .. } | Short::Extension { key, .. }
                    if nibble(key, fork) == digit =>
                {
                    std::mem::replace(&mut node, Short::Empty)
                }
                _ => Short::Empty,
            };
            changed.push((digit, self.graft(old, fork + 1, group)?));
        }
        if let Short::Leaf { key, .. } | Short::Extension { key, .. } = &node {
            changed.push((nibble(key, fork), node.into()));
        }
        self.join(first, fork, [EMPTY_CHILD; 16], changed)
    }

    /// Applies the writes that stay on the path of an extension. The others delete absent keys.
    fn write_extension(
        &mut self,
        key: B256,
        end: usize,
        child: &'a [u8],
        writes: &'a [Write],
    ) -> alloy_rlp::Result<Subtree<'a>> {
        let writes = below(writes, &key, end);
        if writes.is_empty() {
            return Ok(Short::Extension { key, end, child }.into());
        }
        self.write_child(child, end, writes)
    }

    /// Builds the branch at `depth` from its `children` and the `changed` ones, which are empty in
    /// `children`. Fewer than two children leave no branch.
    fn join(
        &mut self,
        key: &B256,
        depth: usize,
        children: [&'a [u8]; 16],
        mut changed: Vec<(u8, Subtree<'a>)>,
    ) -> alloy_rlp::Result<Subtree<'a>> {
        changed.retain(|(_, subtree)| !matches!(subtree, Subtree::Empty));
        let mut kept = (0_u8..)
            .zip(&children)
            .filter(|(_, child)| child.first() != Some(&EMPTY_STRING_CODE));
        let (first, second) = (kept.next(), kept.next());
        match (first, changed.len()) {
            (None, 0) => return Ok(Subtree::Empty),
            (None, 1) => return Ok(changed.remove(0).1),
            (Some((digit, child)), 0) if second.is_none() => {
                let mut key = *key;
                set_nibble(&mut key, depth, digit);
                return self.only_child(child, depth + 1, key);
            }
            _ => {}
        }

        let new = changed
            .iter()
            .map(|(digit, subtree)| (*digit, self.encode(subtree, depth + 1)))
            .collect::<Vec<_>>();
        let mut items: [&[u8]; 16] = children;
        for (digit, reference) in &new {
            items[usize::from(*digit)] = reference.as_slice();
        }
        let mut node = list(items.iter().map(|item| item.len()).sum::<usize>() + 1);
        for item in items {
            node.extend_from_slice(item);
        }
        node.push(EMPTY_STRING_CODE);
        Ok(Subtree::Branch {
            key: *key,
            end: depth,
            node: self.create(node),
        })
    }

    /// The last child of a branch takes the place of the branch.
    fn only_child(
        &mut self,
        child: &'a [u8],
        depth: usize,
        key: B256,
    ) -> alloy_rlp::Result<Subtree<'a>> {
        let node = self
            .paths
            .follow(child, self.source)?
            .ok_or(Error::Custom("empty trie child"))?;
        Ok(match decode_node(node, depth, &key)? {
            Node::Branch(_) => Subtree::Branch {
                key,
                end: depth,
                node: Reference::Unchanged(child),
            },
            Node::Short(node) => node.into(),
        })
    }

    /// Encodes `subtree` for a parent whose path ends at `depth`.
    fn encode(&mut self, subtree: &Subtree<'a>, depth: usize) -> Reference<'a> {
        match subtree {
            Subtree::Empty => Reference::Unchanged(EMPTY_CHILD),
            Subtree::Leaf { key, item } => self.create(encode_short(key, depth, KEY_NIBBLES, item)),
            Subtree::Branch { key, end, node } if *end > depth => {
                self.create(encode_short(key, depth, *end, node.as_slice()))
            }
            Subtree::Branch { node, .. } => match node {
                Reference::Unchanged(item) => Reference::Unchanged(item),
                Reference::New(item, len) => Reference::New(*item, *len),
            },
        }
    }

    fn create(&mut self, node: Vec<u8>) -> Reference<'a> {
        #[cfg(feature = "mpt-metrics")]
        self.paths.hashes.record_node(node.len());
        let mut item = [HASH_CODE; 33];
        if node.len() < 32 {
            item[..node.len()].copy_from_slice(&node);
            return Reference::New(item, node.len());
        }
        let hash = keccak256(&node);
        item[1..].copy_from_slice(hash.as_slice());
        self.created.push((hash, node.into()));
        Reference::New(item, 33)
    }
}

/// Decodes the node at `depth` on the path of `prefix`.
fn decode_node<'a>(node: &'a [u8], depth: usize, prefix: &B256) -> alloy_rlp::Result<Node<'a>> {
    let mut items = Header::decode_bytes(&mut &*node, true)?;
    let first = split_item(&mut items)?;
    let second = split_item(&mut items)?;
    if !items.is_empty() {
        let mut children = [first; 16];
        children[1] = second;
        for child in &mut children[2..] {
            *child = split_item(&mut items)?;
        }
        if items != EMPTY_CHILD || depth >= KEY_NIBBLES {
            return Err(Error::Custom("invalid trie branch"));
        }
        return Ok(Node::Branch(children));
    }

    let path = Header::decode_bytes(&mut &*first, false)?;
    let (&flags, tail) = path
        .split_first()
        .ok_or(Error::Custom("empty trie node path"))?;
    let odd = usize::from(flags & ExtensionNode::ODD_FLAG != 0);
    let end = depth + odd + 2 * tail.len();
    let is_leaf = flags & LeafNode::EVEN_FLAG != 0;
    if end > KEY_NIBBLES || is_leaf != (end == KEY_NIBBLES) || !is_leaf && end == depth {
        return Err(Error::Custom("invalid trie node path"));
    }
    let mut key = *prefix;
    if odd == 1 {
        set_nibble(&mut key, depth, flags & 0x0f);
    }
    let start = depth + odd;
    if start.is_multiple_of(2) {
        key[start / 2..end / 2].copy_from_slice(tail);
    } else {
        for (i, byte) in tail.iter().enumerate() {
            set_nibble(&mut key, start + 2 * i, byte >> 4);
            set_nibble(&mut key, start + 2 * i + 1, byte & 0x0f);
        }
    }
    Ok(Node::Short(if is_leaf {
        Short::Leaf { key, item: second }
    } else {
        Short::Extension {
            key,
            end,
            child: second,
        }
    }))
}

/// A leaf or an extension with the nibbles `start..end` of `key` as its path.
fn encode_short(key: &B256, start: usize, end: usize, item: &[u8]) -> Vec<u8> {
    let mut path = [0; 33];
    let odd = (end - start) % 2;
    if end == KEY_NIBBLES {
        path[0] = LeafNode::EVEN_FLAG;
    }
    if odd == 1 {
        path[0] |= ExtensionNode::ODD_FLAG | nibble(key, start);
    }
    let (start, len) = (start + odd, (end - start) / 2);
    if start.is_multiple_of(2) {
        path[1..=len].copy_from_slice(&key[start / 2..end / 2]);
    } else {
        for (i, byte) in path[1..=len].iter_mut().enumerate() {
            let at = start + 2 * i;
            *byte = nibble(key, at) << 4 | nibble(key, at + 1);
        }
    }

    let path = &path[..=len];
    let mut node = list(path.length() + item.len());
    path.encode(&mut node);
    node.extend_from_slice(item);
    node
}

/// The header of a list, with room for its payload.
fn list(payload_length: usize) -> Vec<u8> {
    let header = Header {
        list: true,
        payload_length,
    };
    let mut node = Vec::with_capacity(header.length() + payload_length);
    header.encode(&mut node);
    node
}

fn nibble(key: &B256, at: usize) -> u8 {
    if at.is_multiple_of(2) {
        key[at / 2] >> 4
    } else {
        key[at / 2] & 0x0f
    }
}

fn set_nibble(key: &mut B256, at: usize, value: u8) {
    let byte = &mut key[at / 2];
    *byte = if at.is_multiple_of(2) {
        *byte & 0x0f | value << 4
    } else {
        *byte & 0xf0 | value
    };
}

fn shared_nibbles(a: &B256, b: &B256) -> usize {
    let mut bytes = a.iter().zip(b).enumerate();
    match bytes.find(|(_, (a, b))| a != b) {
        Some((i, (a, b))) => 2 * i + usize::from(a >> 4 == b >> 4),
        None => KEY_NIBBLES,
    }
}

/// The writes whose key shares its first `depth` nibbles with `key`.
fn below<'a>(writes: &'a [Write], key: &B256, depth: usize) -> &'a [Write] {
    let start = writes
        .iter()
        .position(|write| shared_nibbles(&write.0, key) >= depth);
    let end = writes
        .iter()
        .rposition(|write| shared_nibbles(&write.0, key) >= depth);
    match (start, end) {
        (Some(start), Some(end)) => &writes[start..=end],
        _ => &[],
    }
}

fn by_nibble(writes: &[Write], depth: usize) -> impl Iterator<Item = &[Write]> {
    writes.chunk_by(move |a, b| nibble(&a.0, depth) == nibble(&b.0, depth))
}
