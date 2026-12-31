//! One pass over the canonical bytes of an ordinary block.
//!
//! `etna-core` decodes a block into owned messages, encodes them again to prove that the bytes are
//! canonical, and encodes every commit slot once more to hash it. Here the original bytes serve
//! all three purposes. This works for the one shape that nearly every block has: a single
//! transaction, no evidence, and a last commit whose block ID repeats the header's. Any other
//! block needs the complete check.

// A call costs the guest more than the few instructions of these functions.
#![allow(clippy::inline_always)]

mod sha256;

use self::sha256::MerkleTree;
use alloc::{borrow::Cow, vec::Vec};
use alloy_primitives::B256;
use tendermint::{
    Hash,
    block::{Header, Id},
};
use tendermint_proto::{Protobuf, v0_38::types::Header as RawHeader};

/// What the range verifier needs from a block that
/// [`etna_core::comet::verify::decode_and_verify_body_at_start`] accepts.
#[derive(Debug, PartialEq, Eq)]
pub struct CheckedBody<'a> {
    /// Hash of the supplied header.
    pub comet_hash: B256,
    /// Hash of the block data, which the header commits.
    pub data_hash: Hash,
    /// The only transaction.
    pub transaction: Cow<'a, [u8]>,
    /// For each slot of the last commit, whether it signs the previous block. The first block of a
    /// generation has no last commit.
    pub committed: Option<Vec<bool>>,
}

/// Checks ordinary blocks one after another.
pub struct BodyChecker {
    tree: MerkleTree,
}

impl Default for BodyChecker {
    fn default() -> Self {
        Self {
            tree: MerkleTree::new(),
        }
    }
}

impl BodyChecker {
    /// Checks that `raw` is the canonical encoding of a block with exactly this `header` and with
    /// the body that the header commits.
    ///
    /// Returns `None` if the block is invalid or needs the complete check. A result means that the
    /// complete check accepts the block with the same values.
    pub fn check<'a>(
        &mut self,
        raw: &'a [u8],
        header: &Header,
        height: u64,
        start_height: u64,
    ) -> Option<CheckedBody<'a>> {
        // The first block of a generation has no last commit.
        if header.height.value() != height || height <= start_height.checked_add(1)? {
            return None;
        }
        // Decoding turns these values into `None`, so a decoded header never has them.
        if header.last_block_id.is_none_or(|id| id == Id::default())
            || header.last_results_hash == Some(Hash::None)
        {
            return None;
        }

        self.tree.clear();
        let mut block = Reader(raw);
        let raw_header = block.message(0x0a)?;
        if raw_header != Protobuf::<RawHeader>::encode_vec(header.clone()) {
            return None;
        }
        let mut data = Reader(block.message(0x12)?);
        let transaction = data.message(0x0a)?;
        data.end()?;
        // An encoder can write an empty evidence list or omit it.
        if block.tag(0x1a).is_some() && !block.bytes()?.is_empty() {
            return None;
        }
        let commit = Reader(block.message(0x22)?);
        block.end()?;

        let (comet_hash, block_id) = self.hash_header(raw_header)?;
        let transaction_hash = self.tree.digest(transaction);
        self.tree.push(&transaction_hash);
        let data_hash = Hash::Sha256(self.tree.root());
        let evidence_hash = Hash::Sha256(self.tree.root());
        let (commit_hash, committed) = self.hash_commit(commit, height, block_id)?;
        (header.data_hash == Some(data_hash)
            && header.evidence_hash == Some(evidence_hash)
            && header.last_commit_hash == Some(Hash::Sha256(commit_hash)))
        .then_some(CheckedBody {
            comet_hash: comet_hash.into(),
            data_hash,
            transaction: transaction.into(),
            committed: Some(committed),
        })
    }

    /// The hash of a header and its encoded last block ID. Each leaf is the encoding of one field
    /// as a message of its own. Scalars and byte strings get the first field number there.
    fn hash_header<'a>(&mut self, raw: &'a [u8]) -> Option<([u8; 32], &'a [u8])> {
        let mut fields = Reader(raw);
        self.tree.push(fields.message(0x0a)?);
        self.push_field(&mut fields, 0x12)?;
        let height = fields.0;
        fields.tag(0x18)?;
        fields.varint()?;
        self.tree
            .push_parts(0x08, &height[1..height.len() - fields.0.len()]);
        self.tree.push(fields.message(0x22)?);
        let block_id = fields.message(0x2a)?;
        self.tree.push(block_id);
        for tag in (0x32..=0x72).step_by(8) {
            self.push_field(&mut fields, tag)?;
        }
        fields.end()?;
        Some((self.tree.root(), block_id))
    }

    /// Adds the leaf of a string or byte string, which is empty for an absent field.
    fn push_field(&mut self, fields: &mut Reader<'_>, tag: u8) -> Option<()> {
        let field = fields.0;
        if field.first() == Some(&tag) {
            fields.message(tag)?;
            self.tree
                .push_parts(0x0a, &field[1..field.len() - fields.0.len()]);
        } else {
            self.tree.push(&[]);
        }
        Some(())
    }

    /// The hash of a last commit for `block_id` below `height`, and its slots.
    fn hash_commit(
        &mut self,
        mut commit: Reader<'_>,
        height: u64,
        block_id: &[u8],
    ) -> Option<([u8; 32], Vec<bool>)> {
        commit.tag(0x08)?;
        if commit.varint()? != height - 1 {
            return None;
        }
        if commit.tag(0x10).is_some() && i32::try_from(commit.varint()?).is_err() {
            return None;
        }
        if commit.message(0x1a)? != block_id {
            return None;
        }
        let mut committed = Vec::with_capacity(commit.0.len() / 64);
        while !commit.0.is_empty() {
            let slot = commit.message(0x22)?;
            committed.push(is_committed(slot)?);
            self.tree.push(slot);
        }
        // A commit without a slot counts as absent, which only the complete check decides.
        (!committed.is_empty()).then(|| (self.tree.root(), committed))
    }
}

/// Go's zero time in a slot without a vote.
const ABSENT_SLOT: &[u8] = &[
    0x08, 0x01, 0x1a, 0x0b, 0x08, 0x80, 0x92, 0xb8, 0xc3, 0x98, 0xfe, 0xff, 0xff, 0xff, 0x01,
];

/// Whether a valid commit slot signs the block instead of nil or nothing.
fn is_committed(slot: &[u8]) -> Option<bool> {
    /// The last second of the year 9999.
    const MAX_SECONDS: u64 = 253_402_300_799;

    let mut fields = Reader(slot);
    fields.tag(0x08)?;
    let flag = fields.varint()?;
    if flag == 1 {
        return (slot == ABSENT_SLOT).then_some(false);
    }
    if !matches!(flag, 2 | 3) || fields.message(0x12)?.len() != 20 {
        return None;
    }
    let mut time = Reader(fields.message(0x1a)?);
    time.tag(0x08)?;
    if time.varint()? > MAX_SECONDS {
        return None;
    }
    if !time.0.is_empty() {
        time.tag(0x10)?;
        if time.varint()? > 999_999_999 {
            return None;
        }
        time.end()?;
    }
    let signature = fields.message(0x22)?;
    fields.end()?;
    (signature.len() == 65).then_some(flag == 2)
}

/// Reads the fields of a canonical protobuf message in order. A failed read leaves no guarantee
/// about the position, except that a missing tag consumes nothing.
#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    #[inline(always)]
    fn tag(&mut self, tag: u8) -> Option<()> {
        let (&first, rest) = self.0.split_first()?;
        (first == tag).then(|| self.0 = rest)
    }

    /// A length-delimited field.
    #[inline(always)]
    fn message(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.tag(tag)?;
        self.bytes()
    }

    /// The value of a length-delimited field after its tag.
    #[inline(always)]
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = match self.0.first()? {
            0 => {
                self.0 = &self.0[1..];
                0
            }
            _ => usize::try_from(self.varint()?).ok()?,
        };
        let (bytes, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(bytes)
    }

    /// A nonzero scalar below `2^63` in its shortest form. An encoder omits a zero.
    #[inline(always)]
    fn varint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..63).step_by(7) {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return (byte != 0).then_some(value);
            }
        }
        None
    }

    fn end(self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

#[cfg(test)]
mod tests;
