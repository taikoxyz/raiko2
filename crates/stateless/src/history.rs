//! The headers before the next block of a range.

use crate::witness_db::AncestorHashes;
use alloy_consensus::Header;
use alloy_primitives::B256;
use raiko2_primitives::StatelessValidationError;
use reth_primitives_traits::SealedHeader;
use std::cell::Cell;

/// The parent of the next block and the hashes of the blocks before it, each verified against its
/// child.
#[derive(Debug)]
pub struct BlockHistory {
    /// Consecutive blocks that end with `parent`, oldest first.
    hashes: Vec<B256>,
    parent: SealedHeader,
    /// `None` only if `parent` is the genesis block.
    grandparent_timestamp: Option<u64>,
}

impl BlockHistory {
    /// The caller has authenticated `parent` and its hash. `ancestors` are the headers immediately
    /// before it, oldest first. Execution fails if a block reads the hash of an older one.
    ///
    /// # Errors
    /// Rejects headers that do not link to `parent`. The base fee needs the timestamp of the block
    /// before `parent`, so only the genesis block has no ancestor.
    pub fn new(
        parent: SealedHeader,
        ancestors: &[Header],
    ) -> Result<Self, StatelessValidationError> {
        if parent.number != 0 && ancestors.is_empty() {
            return Err(StatelessValidationError::MissingAncestorHeader);
        }
        let mut hashes = vec![B256::ZERO; ancestors.len() + 1];
        let mut child = parent.header();
        for (hash, header) in hashes.iter_mut().zip(ancestors).rev() {
            *hash = header.hash_slow();
            if *hash != child.parent_hash || header.number.checked_add(1) != Some(child.number) {
                return Err(StatelessValidationError::InvalidAncestorChain);
            }
            child = header;
        }
        hashes[ancestors.len()] = parent.hash();
        Ok(Self {
            hashes,
            grandparent_timestamp: ancestors.last().map(|header| header.timestamp),
            parent,
        })
    }

    pub(crate) const fn parent(&self) -> &SealedHeader {
        &self.parent
    }

    pub(crate) const fn grandparent_timestamp(&self) -> Option<u64> {
        self.grandparent_timestamp
    }

    /// `oldest_read` keeps the lowest block number that is looked up.
    pub(crate) fn hashes<'a>(&'a self, oldest_read: &'a Cell<u64>) -> AncestorHashes<'a> {
        let start = self.parent.number + 1 - self.hashes.len() as u64;
        AncestorHashes::new(start, self.hashes.as_slice()).recording(oldest_read)
    }

    /// `block` is a verified child of the parent.
    pub(crate) fn push(&mut self, block: SealedHeader) {
        self.hashes.push(block.hash());
        self.grandparent_timestamp = Some(self.parent.timestamp);
        self.parent = block;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Consecutive headers from `first` on.
    fn chain(first: u64, len: usize) -> Vec<Header> {
        let mut headers = Vec::<Header>::new();
        for number in (first..).take(len) {
            let parent_hash = headers.last().map_or(B256::ZERO, Header::hash_slow);
            headers.push(Header {
                number,
                parent_hash,
                timestamp: 1000 + 2 * number,
                ..Default::default()
            });
        }
        headers
    }

    fn seal(header: &Header) -> SealedHeader {
        SealedHeader::seal_slow(header.clone())
    }

    #[test]
    fn hashes_follow_the_chain_and_older_blocks_stay_unknown() {
        let headers = chain(7, 9);
        let mut history = BlockHistory::new(seal(&headers[4]), &headers[2..4]).unwrap();
        for (at, header) in headers.iter().enumerate().skip(4) {
            if at > 4 {
                history.push(seal(header));
            }
            assert_eq!(history.parent(), &seal(header));
            assert_eq!(
                history.grandparent_timestamp(),
                Some(headers[at - 1].timestamp)
            );
            let oldest = Cell::new(u64::MAX);
            let hashes = history.hashes(&oldest);
            for known in &headers[2..=at] {
                assert_eq!(hashes.get(known.number), Some(known.hash_slow()));
            }
            assert_eq!(oldest.get(), 9);
            assert_eq!(hashes.get(8), None);
            assert_eq!(hashes.get(header.number + 1), None);
        }
    }

    #[test]
    fn only_linked_ancestors_are_accepted() {
        let headers = chain(3, 4);
        let parent = seal(&headers[3]);
        assert!(BlockHistory::new(parent.clone(), &headers[..3]).is_ok());

        // A missing, changed or misnumbered ancestor breaks a link.
        assert!(BlockHistory::new(parent.clone(), &headers[..2]).is_err());
        let gap = [headers[0].clone(), headers[2].clone()];
        assert!(BlockHistory::new(parent.clone(), &gap).is_err());
        for at in 0..3 {
            let mut changed = headers[..3].to_vec();
            changed[at].timestamp += 1;
            assert!(BlockHistory::new(parent.clone(), &changed).is_err());
        }
        let mut child = headers[3].clone();
        child.number += 1;
        assert!(BlockHistory::new(seal(&child), &headers[..3]).is_err());
    }

    #[test]
    fn only_the_genesis_block_has_no_ancestor() {
        assert!(matches!(
            BlockHistory::new(seal(&chain(1, 1)[0]), &[]),
            Err(StatelessValidationError::MissingAncestorHeader)
        ));
        let blocks = chain(0, 2);
        let mut history = BlockHistory::new(seal(&blocks[0]), &[]).unwrap();
        assert_eq!(history.grandparent_timestamp(), None);
        history.push(seal(&blocks[1]));
        assert_eq!(history.grandparent_timestamp(), Some(blocks[0].timestamp));
    }
}
