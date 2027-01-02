use super::{TriePaths, TrieUpdate, shared_storage_tests::index, update::Write};
use alloy_primitives::{B256, Bytes, keccak256, map::B256Map};
use alloy_rlp::Encodable;
use alloy_trie::{EMPTY_ROOT_HASH, HashBuilder, Nibbles};
use risc0_ethereum_trie::CachedTrie;
use std::{cell::RefCell, collections::BTreeMap};

type Leaves = BTreeMap<B256, Vec<u8>>;
type Updated = (B256, TriePaths, Vec<(B256, Bytes)>);

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u8) -> u8 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        self.0.to_be_bytes()[1] % limit
    }

    /// `near` with up to three other digits, most of them above `depth`, so that keys part from
    /// each other at every depth.
    fn key(&mut self, near: Option<&B256>, depth: u8) -> B256 {
        let mut key = near.copied().unwrap_or_default();
        for _ in 0..self.below(4) {
            let at = if self.below(8) == 0 {
                63
            } else {
                self.below(depth)
            };
            let (byte, shift) = (&mut key[usize::from(at / 2)], 4 * (1 - at % 2));
            *byte = *byte & !(0x0f << shift) | self.below(16) << shift;
        }
        key
    }

    /// Short values make nodes that are embedded in their parent.
    fn value(&mut self) -> Vec<u8> {
        let len = [1, 1, 2, 20, 33, 70][usize::from(self.below(6))];
        (0..len).map(|_| 1 + self.below(255)).collect()
    }
}

fn root(leaves: &Leaves) -> B256 {
    let mut builder = HashBuilder::default();
    for (key, value) in leaves {
        builder.add_leaf(Nibbles::unpack(key), value);
    }
    builder.root()
}

fn nodes(leaves: &Leaves) -> B256Map<Bytes> {
    let mut trie = CachedTrie::default();
    for (key, value) in leaves {
        trie.insert(key, value.clone());
    }
    trie.rlp_nodes()
        .into_iter()
        .map(|node| (keccak256(&node), node))
        .collect()
}

fn write(leaves: &mut Leaves, changes: &BTreeMap<B256, Option<Vec<u8>>>) {
    for (key, value) in changes {
        match value {
            Some(value) => leaves.insert(*key, value.clone()),
            None => leaves.remove(key),
        };
    }
}

fn apply(
    root: B256,
    changes: &BTreeMap<B256, Option<Vec<u8>>>,
    source: &B256Map<Bytes>,
) -> alloy_rlp::Result<Updated> {
    let writes = changes
        .iter()
        .map(|(key, value)| {
            let item = value.as_ref().map(|value| {
                let mut item = Vec::new();
                value.as_slice().encode(&mut item);
                item
            });
            (*key, item)
        })
        .collect::<Vec<Write>>();
    let mut paths = TriePaths::default();
    let mut created = Vec::new();
    let root = TrieUpdate {
        paths: &mut paths,
        source: &index(source),
        created: Some(&mut created),
    }
    .apply(root, &writes)?;
    Ok((root, paths, created))
}

#[test]
fn random_batches_reach_the_root_of_the_remaining_leaves() {
    let mut random = Random(1);
    for case in 0..3000 {
        let depth = [2, 4, 9, 64][case % 4];
        let mut leaves = Leaves::new();
        for _ in 0..random.below(40) {
            let near = leaves.keys().nth(random.below(40).into());
            leaves.insert(random.key(near, depth), random.value());
        }
        let mut source = nodes(&leaves);
        let mut current = root(&leaves);
        for _ in 0..4 {
            let mut changes = BTreeMap::new();
            for _ in 0..random.below(12) {
                let present = leaves.keys().nth(random.below(40).into());
                match (random.below(4), present) {
                    (0, _) | (_, None) => {
                        changes.insert(random.key(present, depth), Some(random.value()));
                    }
                    (1, Some(key)) => {
                        changes.insert(*key, Some(random.value()));
                    }
                    (2, Some(key)) => {
                        changes.insert(*key, None);
                    }
                    _ => {
                        changes.insert(random.key(present, depth), None);
                    }
                }
            }
            if random.below(10) == 0 {
                changes.extend(leaves.keys().map(|key| (*key, None)));
            }
            write(&mut leaves, &changes);

            let (updated, paths, created) = apply(current, &changes, &source).unwrap();
            assert_eq!(updated, root(&leaves), "case {case}: {changes:?}");
            assert!(created.iter().all(|(hash, node)| *hash == keccak256(node)));

            // The opened nodes are enough, and every one of them is needed.
            source.retain(|hash, _| paths.nodes.contains(hash));
            let (again, ..) = apply(current, &changes, &source).unwrap();
            assert_eq!(again, updated);
            for hash in &paths.nodes {
                let node = source.remove(hash).unwrap();
                assert!(apply(current, &changes, &source).is_err());
                source.insert(*hash, node);
            }

            source = nodes(&leaves);
            for (hash, node) in created {
                if let Some(expected) = source.get(&hash) {
                    assert_eq!(&node, expected);
                }
            }
            current = updated;
        }
    }
}

/// All inserts share their first digit, so the first fork lies below it. Deletes of absent keys
/// elsewhere have the same digits at the fork as the keys that stay.
#[test]
fn deletes_beside_the_path_of_the_inserts_change_nothing() {
    let mut random = Random(3);
    for case in 0..3000 {
        let mut leaves = Leaves::new();
        let mut changes = BTreeMap::new();
        for i in 0..27 {
            let mut key = B256::ZERO;
            key[0] = i / 9;
            key[1] = i / 3 % 3;
            key[2] = i % 3;
            if random.below(16) == 0 {
                leaves.insert(key, random.value());
            }
            if i / 9 == 1 && random.below(2) == 0 {
                changes.insert(key, Some(random.value()));
            } else if random.below(2) == 0 {
                changes.insert(key, None);
            }
        }
        let (updated, ..) = apply(root(&leaves), &changes, &nodes(&leaves)).unwrap();
        write(&mut leaves, &changes);
        assert_eq!(updated, root(&leaves), "case {case}: {changes:?}");
    }
}

#[test]
fn created_nodes_complete_the_trie_for_the_next_batch() {
    let mut random = Random(2);
    for _ in 0..200 {
        let mut leaves = Leaves::new();
        let mut source = B256Map::default();
        let mut current = EMPTY_ROOT_HASH;
        for _ in 0..20 {
            let mut changes = BTreeMap::new();
            for _ in 0..random.below(8) {
                let value = (random.below(3) > 0).then(|| random.value());
                let near = leaves.keys().nth(random.below(40).into());
                changes.insert(random.key(near, 6), value);
            }
            write(&mut leaves, &changes);
            let (updated, _, created) = apply(current, &changes, &source).unwrap();
            assert_eq!(updated, root(&leaves));
            source.extend(created);
            assert!(
                nodes(&leaves)
                    .keys()
                    .all(|hash| leaves.is_empty() || source.contains_key(hash))
            );
            current = updated;
        }
    }
}

#[test]
fn rejects_malformed_nodes() {
    let source = RefCell::new(B256Map::default());
    // Stores a node and returns the item that refers to it.
    let node = |items: &[&[u8]]| {
        let payload = items.concat();
        let mut node = Vec::new();
        alloy_rlp::Header {
            list: true,
            payload_length: payload.len(),
        }
        .encode(&mut node);
        node.extend(payload);
        let hash = keccak256(&node);
        source.borrow_mut().insert(hash, Bytes::from(node));
        [&[0xa0], hash.as_slice()].concat()
    };
    let branch = |child: &[u8], value: &[u8]| {
        let mut items = vec![child; 16];
        items.push(value);
        node(&items)
    };
    // `flags` and `bytes` more bytes of the key.
    let path = |flags: u8, bytes: usize| {
        alloy_rlp::encode([&[flags], &[0x11; 32][..bytes]].concat().as_slice())
    };
    let change = BTreeMap::from([(B256::repeat_byte(0x11), Some(vec![1]))]);
    let accepts = |root: &[u8]| {
        let source = source.borrow();
        apply(B256::from_slice(&root[1..]), &change, &source).is_ok()
    };

    let empty = &[0x80];
    let root_leaf = node(&[&path(0x20, 32), &[1]]);
    let leaf = node(&[&path(0x31, 31), &[1]]);
    let root_branch = branch(&leaf, empty);
    assert!(accepts(&root_leaf));
    assert!(accepts(&root_branch));

    let too_long = node(&[&path(0x00, 32), &leaf]);
    let last_branch = branch(&root_branch, empty);
    for (name, root) in [
        ("no items", node(&[])),
        ("one item", node(&[&leaf])),
        ("16 items", node(&[&leaf[..]; 16])),
        ("18 items", node(&[&leaf[..]; 18])),
        ("a branch with a value", branch(&leaf, &[1])),
        (
            "a branch below the last nibble",
            node(&[&path(0x11, 31), &last_branch]),
        ),
        ("no path", node(&[empty, &leaf])),
        ("a short leaf", node(&[&path(0x20, 0), &[1]])),
        ("a leaf past the end of the key", branch(&root_leaf, empty)),
        ("an extension to the end of the key", too_long.clone()),
        (
            "an extension past the end of the key",
            branch(&too_long, empty),
        ),
        ("an empty extension", node(&[&path(0x00, 0), &root_branch])),
    ] {
        assert!(!accepts(&root), "{name}");
    }
}
