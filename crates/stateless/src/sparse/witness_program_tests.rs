use super::{Bytecode, Bytes, WitnessCodePool, witness_program::collect};
use alloy_primitives::{hex, keccak256};
use evm2::interpreter::op as opcode;

fn frame(raw: &Bytes) -> Bytes {
    let mut bytes = u32::try_from(raw.len()).unwrap().to_le_bytes().to_vec();
    bytes.extend_from_slice(raw);
    bytes.resize(4 + (raw.len() + 33).next_multiple_of(8), 0);
    Bytes::from(bytes)
}

#[test]
fn reject_truncated_and_nonzero_program_padding() {
    let valid = frame(&Bytes::from(vec![0x5b; 28672]));
    let mut bad = valid.to_vec();
    *bad.last_mut().unwrap() = 1;
    assert!(collect(&[Bytes::from(bad)]).is_err());
    assert!(collect(&[valid.slice(..valid.len() - 1)]).is_err());
    assert!(collect(&[valid.slice(..3)]).is_err());
    for invalid in [0u32, 1, 28_680, u32::MAX] {
        let mut wrong = valid.to_vec();
        wrong[..4].copy_from_slice(&invalid.to_le_bytes());
        assert!(collect(&[wrong.into()]).is_err());
    }
    assert!(collect(&[valid]).is_ok());
}

fn compare(bytes: &Bytes) {
    let mut hinted = frame(bytes).to_vec();
    hinted[3] ^= 0x80;
    let got = collect(&[frame(bytes), Bytes::from(hinted)]);
    let reference = Bytecode::new_raw_checked(bytes.clone());
    assert_eq!(got.is_ok(), reference.is_ok());
    if let (Ok(got), Ok(reference)) = (got, reference) {
        assert_eq!(got.len(), 2);
        for (hash, program) in got {
            assert_eq!(program.kind(), reference.kind());
            assert_eq!(program.original_byte_slice(), bytes.as_ref());
            assert_eq!(program.legacy_jump_table(), reference.legacy_jump_table());
            assert_eq!(hash, keccak256(bytes));
        }
    }
}

#[test]
fn aligned_legacy_matches_evm2() {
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
fn truncated_push_and_immediates_match_evm2() {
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
            let raw = Bytes::from(v);
            let valid = head[1] != 0x01 || (n == 23 && head[2] == 0);
            assert_eq!(
                WitnessCodePool::new(std::slice::from_ref(&raw)).is_ok(),
                valid
            );
            assert_eq!(
                WitnessCodePool::from_sp1_frames(&[frame(&raw)]).is_ok(),
                valid
            );
            compare(&raw);
        }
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
fn schedule_jump_index_after_at_most_one_direct_near_jump() {
    let near_stop = hex!("6003565b00");
    let near_then_far = hex!("6003565b602056");
    let near_loop = hex!("5b600056");
    let near_push2 = hex!("610004565b00");
    let far_push2 = hex!("610104565b00");
    let solc_non_payable_entry = hex!("608060405234801561000f575f5ffd5b50");
    for (program, warm) in [
        (&[opcode::STOP, opcode::JUMP][..], false),
        (&[opcode::PUSH1, opcode::JUMP, opcode::STOP], false),
        (&[opcode::PUSH1, 31, opcode::JUMP], true),
        (&[opcode::PUSH1, 32, opcode::JUMP], true),
        (&[opcode::PUSH2, 0, 3, opcode::JUMPI], true),
        (&[opcode::PUSH2, 1, 3, opcode::JUMPI], true),
        (&[opcode::PUSH32, opcode::JUMP], false),
        (&[opcode::JUMP], true),
        (&near_stop, false),
        (&near_then_far, true),
        (&near_loop, true),
        (&near_push2, false),
        (&far_push2, true),
        (&solc_non_payable_entry, true),
    ] {
        let mut code = program.to_vec();
        code.resize(512, 0);
        let word = WitnessCodePool::sp1_code_header(&code).unwrap();
        assert_eq!(word & 0x7fff_ffff, 512);
        assert_eq!(word >> 31, u32::from(warm), "{program:02x?}");
    }
    let truncated = [opcode::PUSH2, opcode::JUMP];
    assert_eq!(WitnessCodePool::sp1_code_header(&truncated), Some(2));
}
