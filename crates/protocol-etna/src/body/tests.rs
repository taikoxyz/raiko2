//! `etna-core` is the reference. Whatever the fast check accepts, the complete check must accept with
//! the same values. The fields are written by hand, so that a header can commit to bytes that no
//! encoder produces.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use super::*;
use alloc::vec;
use etna_core::comet::{
    native::CommitSig,
    verify::{data_hash, decode_and_verify_body_at_start, header_hash},
};
use prost::Message;
use tendermint::merkle::simple_hash_from_byte_vectors;
use tendermint_proto::{
    google::protobuf::Timestamp,
    v0_38::{
        types::{BlockId, CommitSig as RawCommitSig, PartSetHeader},
        version::Consensus,
    },
};

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        (self.0 >> 33) as usize % limit
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.below(256) as u8).collect()
    }

    fn pick<T: Clone>(&mut self, values: &[T]) -> T {
        values[self.below(values.len())].clone()
    }

    fn mutate(&mut self, bytes: &mut Vec<u8>) {
        let at = self.below(bytes.len().max(1));
        match self.below(8) {
            0 if !bytes.is_empty() => {
                bytes.remove(at);
            }
            1 => bytes.insert(at, self.pick(&[0, 1, 0x80, 0xff])),
            // A longer form of the same varint.
            2 if !bytes.is_empty() && bytes[at] < 0x80 => {
                bytes[at] |= 0x80;
                bytes.insert(at + 1, 0);
            }
            3 => bytes.truncate(at),
            4 => {
                let extra = self.pick(&[&[0x08, 0][..], &[0x10, 0], &[0x22, 0], &[0x78, 1]]);
                bytes.extend_from_slice(extra);
            }
            5 if !bytes.is_empty() => bytes[at] = self.pick(&[0, 1, 2, 3, 4, 0x7f, 0x80, 0xff]),
            _ if !bytes.is_empty() => bytes[at] ^= 1 << self.below(8),
            _ => {}
        }
    }
}

fn varint(mut value: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}

fn field(tag: u8, body: &[u8]) -> Vec<u8> {
    [&[tag], varint(body.len() as u64).as_slice(), body].concat()
}

/// The encoded parts of a block. Only the header is a message.
#[derive(Clone)]
struct Parts {
    header: RawHeader,
    data: Vec<u8>,
    evidence: Vec<u8>,
    /// The fields of the last commit before its slots.
    commit: Vec<u8>,
    slots: Vec<Vec<u8>>,
}

impl Parts {
    fn random(random: &mut Random) -> Self {
        let block_id = BlockId {
            hash: random.bytes(32),
            part_set_header: Some(PartSetHeader {
                total: 1 + random.below(300) as u32,
                hash: random.bytes(32),
            }),
        };
        let height = 3 + random.below(300) as i64;
        let round = random.pick(&[0, 0, 1, 200, i32::MAX as u64]);
        let mut commit = [vec![0x08], varint(height as u64 - 1)].concat();
        if round > 0 {
            commit.push(0x10);
            commit.extend(varint(round));
        }
        commit.extend(field(0x1a, &block_id.encode_to_vec()));
        let slots = (0..=random.below(9))
            .map(|_| slot(random).encode_to_vec())
            .collect();
        let hash = |random: &mut Random| random.bytes(32);
        let header = RawHeader {
            version: Some(Consensus {
                block: 11,
                app: random.pick(&[0, 1, 1 << 40]),
            }),
            chain_id: random.pick(&["etna-1", "a"]).into(),
            height,
            time: Some(timestamp(random)),
            last_block_id: Some(block_id),
            last_commit_hash: Vec::new(),
            data_hash: Vec::new(),
            validators_hash: hash(random),
            next_validators_hash: hash(random),
            consensus_hash: hash(random),
            app_hash: {
                let len = random.pick(&[0, 8, 32]);
                random.bytes(len)
            },
            last_results_hash: {
                let len = random.pick(&[0, 32]);
                random.bytes(len)
            },
            evidence_hash: Vec::new(),
            proposer_address: random.bytes(20),
        };
        let len = random.pick(&[1, 5, 64, 300, 5000]);
        let mut block = Self {
            header,
            data: field(0x0a, &random.bytes(len)),
            evidence: random.pick(&[vec![], vec![0x1a, 0]]),
            commit,
            slots,
        };
        block.commit_hashes();
        block
    }

    /// Lets the header commit to whatever the parts are.
    fn commit_hashes(&mut self) {
        let merkle =
            |items: &[Vec<u8>]| simple_hash_from_byte_vectors::<sha2::Sha256>(items).to_vec();
        let transaction = Reader(&self.data).message(0x0a).unwrap_or_default();
        self.header.data_hash = data_hash(&[transaction.to_vec()]).as_bytes().to_vec();
        self.header.evidence_hash = merkle(&[]);
        self.header.last_commit_hash = merkle(&self.slots);
    }

    fn encode(&self) -> Vec<u8> {
        let slots = self.slots.iter().flat_map(|slot| field(0x22, slot));
        let commit = self.commit.iter().copied().chain(slots).collect::<Vec<_>>();
        [
            field(0x0a, &self.header.encode_to_vec()),
            field(0x12, &self.data),
            self.evidence.clone(),
            field(0x22, &commit),
        ]
        .concat()
    }
}

fn timestamp(random: &mut Random) -> Timestamp {
    Timestamp {
        seconds: random.pick(&[1, 1_700_000_000, 253_402_300_799]),
        nanos: random.pick(&[0, 1, 999_999_999]),
    }
}

fn slot(random: &mut Random) -> RawCommitSig {
    let flag = random.pick(&[1, 2, 2, 2, 3]);
    if flag == 1 {
        return CommitSig::BlockIdFlagAbsent.into();
    }
    RawCommitSig {
        block_id_flag: flag,
        validator_address: random.bytes(20),
        timestamp: Some(timestamp(random)),
        signature: random.bytes(65),
    }
}

/// Compares both checks and returns whether the fast one and the complete one accept.
fn compare(checker: &mut BodyChecker, raw: &[u8], header: &Header, start: u64) -> [bool; 2] {
    let height = header.height.value();
    let complete = decode_and_verify_body_at_start(raw, height, start)
        .ok()
        .filter(|(_, block)| block.header == *header);
    let Some(body) = checker.check(raw, header, height, start) else {
        return [false, complete.is_some()];
    };
    let (raw_block, mut block) = complete.expect("only the fast check accepts this block");
    assert!(
        raw_block
            .evidence
            .is_none_or(|list| list.evidence.is_empty())
    );
    assert_eq!(Hash::Sha256(body.comet_hash.0), header_hash(header));
    assert_eq!(Some(body.data_hash), header.data_hash);
    assert_eq!(body.transaction, block.data.pop().unwrap());
    let committed = block
        .last_commit
        .unwrap()
        .signatures
        .iter()
        .map(|slot| matches!(slot, CommitSig::BlockIdFlagCommit { .. }))
        .collect();
    assert_eq!(body.committed, Some(committed));
    [true; 2]
}

#[test]
fn accepts_every_ordinary_block() {
    let mut random = Random(1);
    let mut checker = BodyChecker::default();
    for _ in 0..2000 {
        let block = Parts::random(&mut random);
        let header = block.header.clone().try_into().unwrap();
        assert_eq!(
            compare(&mut checker, &block.encode(), &header, 0),
            [true; 2]
        );
        // The first block of a generation cannot have this last commit.
        let start = header.height.value() - 1;
        assert_eq!(
            compare(&mut checker, &block.encode(), &header, start),
            [false; 2]
        );
    }
}

#[test]
fn accepts_nothing_that_the_complete_check_rejects() {
    let mut random = Random(2);
    let mut checker = BodyChecker::default();
    let mut accepted = 0;
    for _ in 0..60_000 {
        let mut block = Parts::random(&mut random);
        match random.below(8) {
            // The header commits to the changed slots.
            0 | 1 => {
                let at = random.below(block.slots.len());
                random.mutate(&mut block.slots[at]);
            }
            5 => {
                let (address, signature) = random.pick(&[(19, 65), (21, 65), (20, 64), (20, 66)]);
                let sig = RawCommitSig {
                    validator_address: random.bytes(address),
                    signature: random.bytes(signature),
                    ..slot(&mut random)
                };
                block.slots.push(sig.encode_to_vec());
            }
            6 => block.slots.clear(),
            // No hash covers these fields.
            2 => random.mutate(&mut block.commit),
            3 => random.mutate(&mut block.data),
            4 => {
                let extra = field(0x0a, &[]);
                let fields = [
                    &mut block.header.app_hash,
                    &mut block.header.last_results_hash,
                    &mut block.header.validators_hash,
                    &mut block.header.proposer_address,
                    &mut block.header.last_block_id.as_mut().unwrap().hash,
                    &mut block.data,
                ];
                let count = fields.len();
                let target = fields.into_iter().nth(random.below(count)).unwrap();
                *target = random.pick(&[vec![], extra, vec![0; 32]]);
            }
            7 => {
                block.evidence =
                    field(0x1a, &random.pick(&[vec![0x0a, 0], vec![0x0a, 2, 0x0a, 0]]));
            }
            _ => {}
        }
        block.commit_hashes();
        let Ok(header) = block.header.clone().try_into() else {
            continue;
        };
        let raw = block.encode();
        accepted += usize::from(compare(&mut checker, &raw, &header, 0)[0]);

        // The header no longer matches, or it is the one of the changed bytes.
        let mut raw = raw;
        random.mutate(&mut raw);
        compare(&mut checker, &raw, &header, 0);
        if let Some(header) = Reader(&raw)
            .message(0x0a)
            .and_then(|header| Protobuf::<RawHeader>::decode(header).ok())
        {
            compare(&mut checker, &raw, &header, 0);
        }
    }
    // Many changes leave a valid block, such as another nonzero address or signature.
    assert!(accepted > 10_000, "{accepted}");
}

#[test]
fn leaves_unusual_blocks_to_the_complete_check() {
    let mut checker = BodyChecker::default();
    let block = Parts::random(&mut Random(3));

    // A generation starts with a block that has no last commit.
    let mut first = block.clone();
    first.header.last_block_id = None;
    first.slots.clear();
    first.commit_hashes();
    let header = first.header.clone().try_into().unwrap();
    let raw = [
        field(0x0a, &first.header.encode_to_vec()),
        field(0x12, &first.data),
    ]
    .concat();
    let start = first.header.height as u64 - 1;
    assert_eq!(compare(&mut checker, &raw, &header, start), [false, true]);
    assert_eq!(compare(&mut checker, &raw, &header, 0), [false, false]);

    // Decoding turns these header values into `None`, so no block has them.
    let mut empty = block.clone();
    empty.header.last_results_hash.clear();
    let mut header = Header::try_from(empty.header.clone()).unwrap();
    header.last_results_hash = Some(Hash::None);
    assert_eq!(
        compare(&mut checker, &empty.encode(), &header, 0),
        [false; 2]
    );
    let no_block = BlockId {
        hash: Vec::new(),
        part_set_header: Some(PartSetHeader::default()),
    };
    empty.commit = [vec![0x08], varint(empty.header.height as u64 - 1)].concat();
    empty.commit.extend(field(0x1a, &no_block.encode_to_vec()));
    empty.header.last_block_id = Some(no_block);
    let mut header = Header::try_from(empty.header.clone()).unwrap();
    assert_eq!(header.last_block_id, None);
    header.last_block_id = Some(Id::default());
    assert_eq!(
        compare(&mut checker, &empty.encode(), &header, 0),
        [false; 2]
    );

    // The hashes of a failed check do not reach the next one.
    let header = block.header.clone().try_into().unwrap();
    let mut wrong = block.clone();
    wrong.slots.pop();
    wrong.slots.push(vec![0]);
    assert_eq!(
        compare(&mut checker, &wrong.encode(), &header, 0),
        [false; 2]
    );
    assert_eq!(
        compare(&mut checker, &block.encode(), &header, 0),
        [true; 2]
    );
}
