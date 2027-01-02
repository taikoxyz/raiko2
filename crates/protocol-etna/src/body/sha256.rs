//! SHA-256 over message words, for the Merkle trees of Comet headers and commits.
//!
//! These trees hash many short messages. An inner node takes two digests whose words the
//! compression function has just written, so it needs no bytes at all.

// A call costs the guest more than the few instructions of these functions, and a word is the low
// half of its `u64`.
#![allow(clippy::inline_always, clippy::cast_possible_truncation)]

use alloc::vec::Vec;

/// The words of a digest, each in the low half. The SP1 precompile uses this layout.
type Digest = [u64; 8];

const INITIAL: Digest = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// Hashes one message after another with the same message schedule.
struct Sha256 {
    /// The words of the current block come first, each in the low half.
    schedule: [u64; 64],
}

impl Sha256 {
    const fn new() -> Self {
        Self { schedule: [0; 64] }
    }

    /// The digest of `prefix` followed by `data`.
    fn digest<const N: usize>(&mut self, prefix: [u8; N], data: &[u8]) -> Digest {
        const { assert!(N < 4) };
        let bits = 8 * (N + data.len()) as u64;
        let mut state = INITIAL;
        let mut at = 0;
        let mut first = [0; 4];
        first[..N].copy_from_slice(&prefix);
        let mut rest = data;
        if N > 0 {
            if let Some((head, tail)) = data.split_at_checked(4 - N) {
                first[N..].copy_from_slice(head);
                self.schedule[0] = u32::from_be_bytes(first).into();
                at = 1;
                rest = tail;
            } else {
                first[N..N + data.len()].copy_from_slice(data);
                rest = &first[..N + data.len()];
            }
        }

        let (mut words, tail) = rest.as_chunks::<4>();
        while let Some((block, more)) = words.split_at_checked(16 - at) {
            copy_words(&mut self.schedule[at..16], block);
            compress(&mut state, &mut self.schedule);
            at = 0;
            words = more;
        }
        copy_words(&mut self.schedule[at..at + words.len()], words);
        at += words.len();

        let mut last = [0; 4];
        last[..tail.len()].copy_from_slice(tail);
        last[tail.len()] = 0x80;
        self.schedule[at] = u32::from_be_bytes(last).into();
        at += 1;
        if at > 14 {
            self.schedule[at..16].fill(0);
            compress(&mut state, &mut self.schedule);
            at = 0;
        }
        self.schedule[at..14].fill(0);
        self.schedule[14] = bits >> 32;
        self.schedule[15] = bits & 0xffff_ffff;
        compress(&mut state, &mut self.schedule);
        state
    }

    /// The digest of the byte one followed by two digests.
    fn inner(&mut self, left: &Digest, right: &Digest) -> Digest {
        let mut state = INITIAL;
        let mut last = 1;
        for (word, &next) in self.schedule.iter_mut().zip(left.iter().chain(right)) {
            *word = last << 24 & 0xffff_ffff | next >> 8;
            last = next;
        }
        compress(&mut state, &mut self.schedule);
        self.schedule[0] = last << 24 & 0xffff_ffff | 0x80_0000;
        self.schedule[1..15].fill(0);
        self.schedule[15] = 8 * 65;
        compress(&mut state, &mut self.schedule);
        state
    }
}

/// Builds Comet Merkle roots from the leaves in order.
///
/// The left subtree of a node is the largest complete one that leaves something for the right.
pub(super) struct MerkleTree {
    hasher: Sha256,
    /// The complete subtrees so far with their leaf counts, which decrease.
    subtrees: Vec<(usize, Digest)>,
}

impl MerkleTree {
    pub(super) const fn new() -> Self {
        Self {
            hasher: Sha256::new(),
            subtrees: Vec::new(),
        }
    }

    /// Forgets the leaves that no root covers yet.
    pub(super) fn clear(&mut self) {
        self.subtrees.clear();
    }

    /// The plain digest of `data`, which adds no leaf.
    pub(super) fn digest(&mut self, data: &[u8]) -> [u8; 32] {
        to_bytes(&self.hasher.digest([], data))
    }

    /// Adds the leaf `data`.
    pub(super) fn push(&mut self, data: &[u8]) {
        let leaf = self.hasher.digest([0], data);
        self.add(leaf);
    }

    /// Adds the leaf that consists of the byte `first` and `rest`.
    pub(super) fn push_parts(&mut self, first: u8, rest: &[u8]) {
        let leaf = self.hasher.digest([0, first], rest);
        self.add(leaf);
    }

    fn add(&mut self, mut node: Digest) {
        let mut len = 1;
        while let Some((_, left)) = self.subtrees.pop_if(|(left, _)| *left == len) {
            node = self.hasher.inner(&left, &node);
            len *= 2;
        }
        self.subtrees.push((len, node));
    }

    /// The root of all leaves since the last root.
    pub(super) fn root(&mut self) -> [u8; 32] {
        let Some((_, mut node)) = self.subtrees.pop() else {
            return self.digest(&[]);
        };
        while let Some((_, left)) = self.subtrees.pop() {
            node = self.hasher.inner(&left, &node);
        }
        to_bytes(&node)
    }
}

fn to_bytes(digest: &Digest) -> [u8; 32] {
    let mut bytes = [0; 32];
    for (bytes, &word) in bytes.as_chunks_mut().0.iter_mut().zip(digest) {
        *bytes = (word as u32).to_be_bytes();
    }
    bytes
}

/// Copies big-endian words into the low halves of `target`, whose high halves are zero.
///
/// The zkVM has no byte swap. One load and one store for each byte cost less than a load, shifts
/// and masks.
#[cfg(target_endian = "little")]
#[inline(always)]
fn copy_words(target: &mut [u64], source: &[[u8; 4]]) {
    #[inline(always)]
    fn copy(target: &mut u64, source: &[u8; 4]) {
        let bytes = core::ptr::from_mut(target).cast::<u8>();
        for (i, byte) in source.iter().enumerate() {
            // SAFETY: `i < 4`. The volatile read keeps the compiler from merging the bytes.
            #[allow(unsafe_code)]
            unsafe {
                bytes
                    .add(3 - i)
                    .write(core::ptr::from_ref(byte).read_volatile());
            }
        }
    }

    let (targets, target_rest) = target.as_chunks_mut::<4>();
    let (sources, source_rest) = source.as_chunks::<4>();
    for (target, source) in targets.iter_mut().zip(sources) {
        copy(&mut target[0], &source[0]);
        copy(&mut target[1], &source[1]);
        copy(&mut target[2], &source[2]);
        copy(&mut target[3], &source[3]);
    }
    for (target, source) in target_rest.iter_mut().zip(source_rest) {
        copy(target, source);
    }
}

#[cfg(target_endian = "big")]
fn copy_words(target: &mut [u64], source: &[[u8; 4]]) {
    for (target, &source) in target.iter_mut().zip(source) {
        *target = u32::from_be_bytes(source).into();
    }
}

/// Applies the block in the first 16 words of `schedule` to `state`.
#[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
#[inline(always)]
fn compress(state: &mut Digest, schedule: &mut [u64; 64]) {
    const SHA_EXTEND: u64 = 0x0030_0105;
    const SHA_COMPRESS: u64 = 0x0001_0106;
    // SAFETY: Both SP1 precompiles take aligned words. The first one derives the last 48 words of
    // the schedule, and the second one reads all 64 and updates the state.
    #[allow(unsafe_code)]
    unsafe {
        core::arch::asm!(
            "ecall",
            in("t0") SHA_EXTEND,
            in("a0") schedule,
            in("a1") 0,
            options(nostack, preserves_flags),
        );
        core::arch::asm!(
            "ecall",
            in("t0") SHA_COMPRESS,
            in("a0") schedule,
            in("a1") state,
            options(nostack, preserves_flags),
        );
    }
}

#[cfg(not(all(target_os = "zkvm", target_arch = "riscv64")))]
fn compress(state: &mut Digest, schedule: &mut [u64; 64]) {
    let mut block = [0; 64];
    for (bytes, &word) in block.as_chunks_mut().0.iter_mut().zip(&*schedule) {
        *bytes = (word as u32).to_be_bytes();
    }
    let mut words = state.map(|word| word as u32);
    sha2::compress256(&mut words, &[block.into()]);
    *state = words.map(u64::from);
}

#[cfg(test)]
mod tests {
    use super::{MerkleTree, Sha256, to_bytes};
    use alloc::vec::Vec;
    use sha2::Digest;
    use tendermint::merkle::simple_hash_from_byte_vectors;

    #[test]
    fn digests_match_sha2_at_every_length_and_alignment() {
        let bytes = (0..300_u32).map(|i| (i * 7 + 3) as u8).collect::<Vec<_>>();
        // One hasher for all messages shows that a digest leaves nothing behind.
        let mut hasher = Sha256::new();
        for start in 0..8 {
            for end in start..bytes.len() {
                let data = &bytes[start..end];
                let expected = |prefix: &[u8]| {
                    let digest = sha2::Sha256::new().chain_update(prefix).chain_update(data);
                    <[u8; 32]>::from(digest.finalize())
                };
                assert_eq!(to_bytes(&hasher.digest([], data)), expected(&[]));
                assert_eq!(to_bytes(&hasher.digest([0], data)), expected(&[0]));
                assert_eq!(to_bytes(&hasher.digest([0, 9], data)), expected(&[0, 9]));
            }
        }
    }

    #[test]
    fn roots_match_tendermint_for_every_leaf_count() {
        let mut tree = MerkleTree::new();
        for count in 0..=130_usize {
            let leaves = (0..count)
                .map(|i| (0..(i * 37 + count) % 150).map(|j| (i ^ j) as u8).collect())
                .collect::<Vec<Vec<u8>>>();
            for (i, leaf) in leaves.iter().enumerate() {
                match leaf.split_first() {
                    Some((&first, rest)) if i % 3 == 0 => tree.push_parts(first, rest),
                    _ => tree.push(leaf),
                }
            }
            assert_eq!(
                tree.root(),
                simple_hash_from_byte_vectors::<sha2::Sha256>(&leaves),
                "{count} leaves"
            );
        }
    }
}
