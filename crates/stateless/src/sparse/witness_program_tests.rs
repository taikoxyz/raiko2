use super::{
    Bytecode, Bytes,
    witness_program::{self, collect},
};
use alloy_primitives::keccak256;
use reth_revm::bytecode::opcode;

fn frame(raw: &Bytes) -> Bytes {
    let mut bytes = u32::try_from(raw.len()).unwrap().to_le_bytes().to_vec();
    bytes.extend_from_slice(raw);
    bytes.resize(4 + (raw.len() + 33).next_multiple_of(8), 0);
    Bytes::from(bytes)
}

fn decode(
    raw: &Bytes,
    previous: Option<&Bytecode>,
    carry: &mut Vec<u8>,
) -> Result<Bytecode, raiko2_primitives::StatelessValidationError> {
    witness_program::decode(&frame(raw).slice(4..), raw.len(), previous, carry)
}

#[test]
fn reject_truncated_and_nonzero_program_padding() {
    let valid = frame(&Bytes::from(vec![0x5b; 28672]));
    let mut bad = valid.to_vec();
    *bad.last_mut().unwrap() = 1;
    assert!(collect(&[Bytes::from(bad)]).is_err());
    assert!(collect(&[valid.slice(..valid.len() - 1)]).is_err());
    assert!(collect(&[valid.slice(..3)]).is_err());
    assert!(collect(&[valid]).is_ok());
}

fn compare(bytes: &Bytes) {
    let got = decode(bytes, None, &mut Vec::new());
    let reference = Bytecode::new_raw_checked(bytes.clone());
    assert_eq!(got.is_ok(), reference.is_ok());
    if let (Ok(got), Ok(reference)) = (got, reference) {
        assert_eq!(got.kind(), reference.kind());
        assert_eq!(got.original_byte_slice(), bytes.as_ref());
        assert_eq!(got.bytes_slice(), reference.bytes_slice());
        assert_eq!(got.legacy_jump_table(), reference.legacy_jump_table());
        assert_eq!(got.len(), reference.len());
        assert_eq!(keccak256(got.original_byte_slice()), keccak256(bytes));
    }
}

#[test]
fn aligned_legacy_matches_revm() {
    let mut seed = 9_u64;
    let mut data = vec![0; 65_536 + 8];
    for b in &mut data {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        *b = seed.to_le_bytes()[0];
    }
    let bytes = Bytes::from(data);
    for offset in 0..8 {
        for len in (0..=544).chain([1024, 24576, 28672, 65536]) {
            compare(&bytes.slice(offset..offset + len));
        }
    }
}

#[test]
fn truncated_push_and_immediates_match_revm() {
    for n in [266, 267, 512, 513, 1057] {
        for op in 0..=255u8 {
            let mut v = vec![opcode::JUMPDEST; n];
            v.push(op);
            compare(&Bytes::from(v.clone()));
            v.push(opcode::STOP);
            compare(&Bytes::from(v));
        }
        for op in opcode::PUSH1..=opcode::PUSH32 {
            for rem in 0..=33 {
                let mut v = vec![opcode::STOP; n];
                v.push(op);
                v.extend(std::iter::repeat_n(opcode::JUMPDEST, rem));
                compare(&Bytes::from(v));
            }
        }
    }
}

#[test]
fn preserves_7702_validation_and_reserved_prefix() {
    for n in [2, 3, 22, 23, 24, 512, 28672] {
        for head in [[0xef, 0x01, 0x00], [0xef, 0x01, 0x01], [0xef, 0x00, 0x00]] {
            let mut v = head.to_vec();
            v.resize(n, 0x5b);
            compare(&Bytes::from(v));
        }
    }
}

#[test]
fn page_reuse_matches_reference_across_push_and_page_boundaries() {
    let mut seed = 0x7883_1234_u64;
    for len in [512, 1024, 4096, 28672] {
        let mut v = vec![0; len + 64];
        for b in &mut v {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *b = seed.to_le_bytes()[0];
        }
        // End a page inside a PUSH, with both a valid and an immediate JUMPDEST.
        v[..len].fill(opcode::STOP);
        v[len - 11] = opcode::JUMPDEST;
        v[len - 5] = opcode::PUSH32;
        v[len - 1] = opcode::JUMPDEST;
        let mut carry = Vec::new();
        let prev = decode(&Bytes::copy_from_slice(&v), None, &mut carry).unwrap();
        for offset in len - 36..=len + 35 {
            for op in [opcode::JUMPDEST, opcode::PUSH32, opcode::DUPN, opcode::STOP] {
                let mut next = v.clone();
                next[offset] = op;
                let bytes = Bytes::from(next);
                let got = decode(&bytes, Some(&prev), &mut carry.clone()).unwrap();
                let reference = Bytecode::new_raw_checked(bytes).unwrap();
                assert_eq!(got.legacy_jump_table(), reference.legacy_jump_table());
                assert_eq!(got.bytes_slice(), reference.bytes_slice());
            }
        }
    }
}

#[test]
fn reuse_matches_revm_through_a_sequence_of_different_lengths() {
    let mut previous = None;
    let mut carry = Vec::new();
    for len in [0, 266, 512, 513, 514, 1026, 1024, 8192, 28672, 4098, 266, 0] {
        let data = Bytes::from(vec![opcode::JUMPDEST; len]);
        let got = decode(&data, previous.as_ref(), &mut carry).unwrap();
        let reference = Bytecode::new_raw_checked(data).unwrap();
        assert_eq!(got.legacy_jump_table(), reference.legacy_jump_table());
        assert_eq!(got.bytes_slice(), reference.bytes_slice());
        previous = Some(got);
    }
}

#[test]
fn same_page_different_entry_offset_still_checks_each_jump_and_hash() {
    let mut entries = Vec::new();
    for rem in [0_usize, 32, 32, 12, 1, 0, 0, 23, 31, 0] {
        let mut v = vec![opcode::JUMPDEST; 3 * 4096 + 96];
        if rem != 0 {
            v[4095] = opcode::PUSH1 + u8::try_from(rem - 1).unwrap();
        }
        v[8191] = opcode::PUSH32;
        v[12287] = opcode::PUSH1;
        entries.push(Bytes::from(v));
    }
    for (raw, (hash, program)) in entries
        .iter()
        .zip(collect(&entries.iter().map(frame).collect::<Vec<_>>()).unwrap())
    {
        let reference = Bytecode::new_raw_checked(raw.clone()).unwrap();
        assert_eq!(keccak256(raw), hash);
        assert_eq!(program.bytes_slice(), reference.bytes_slice());
        assert_eq!(program.legacy_jump_table(), reference.legacy_jump_table());
    }
}

#[test]
fn word_scan_page_lengths_and_offsets_match_reference() {
    for n in [266, 4095, 4096, 4097, 28672] {
        for offset in 0..8 {
            let mut bytes = vec![opcode::JUMPDEST; n + offset];
            for i in (0..n).step_by(11) {
                bytes[offset + i] = 0x5a;
            }
            for at in [0, 1, 7, 8, 9, 253, n - 33, n - 2, n - 1] {
                let mut next = bytes.clone();
                next[offset + at] = opcode::PUSH32;
                let raw = Bytes::from(next);
                let input = raw.slice(offset..);
                let reference = Bytecode::new_raw_checked(input.clone()).unwrap();
                let mut padded = raw.to_vec();
                padded.resize(offset + n + 40, 0);
                let got = witness_program::decode(
                    &Bytes::from(padded).slice(offset..),
                    n,
                    None,
                    &mut Vec::new(),
                )
                .unwrap();
                assert_eq!(reference.legacy_jump_table(), got.legacy_jump_table());
                assert_eq!(reference.bytes_slice(), got.bytes_slice());
            }
        }
    }
}
