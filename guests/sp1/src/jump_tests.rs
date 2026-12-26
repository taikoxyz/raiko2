use revm::{
    bytecode::{opcode, Bytecode, JumpTable},
    primitives::Bytes,
};

fn reference(code: Bytes) -> JumpTable {
    Bytecode::new_legacy(code)
        .legacy_jump_table()
        .unwrap()
        .clone()
}

fn compare(raw: &[u8]) {
    let even = Bytes::copy_from_slice(raw);
    // The scan reads code at an odd address byte by byte.
    let odd = Bytes::from([&[0], raw].concat()).slice(1..);
    assert!(raw.is_empty() || odd.as_ptr().addr() % 2 == 1);
    let expected = reference(even.clone());
    for (code, prewarm) in [(&even, false), (&even, true), (&odd, true)] {
        let jumps = JumpTable::deferred(code.clone(), prewarm);
        assert_eq!(jumps.len(), raw.len());
        assert_eq!(jumps.is_empty(), raw.is_empty());
        assert!(!jumps.is_valid(usize::MAX));
        assert!(!jumps.is_valid(raw.len()));
        for pc in (0..raw.len()).rev() {
            assert_eq!(
                jumps.is_valid(pc),
                expected.is_valid(pc),
                "pc={pc}, len={}",
                raw.len()
            );
        }
        assert_eq!(jumps.clone().as_slice(), expected.as_slice());
        assert_eq!(jumps, expected);
    }
}

#[test]
fn push_data_across_checkpoints_and_truncated_tails() {
    for push in opcode::PUSH1..=opcode::PUSH32 {
        for pc in 0..64 {
            let mut code = [opcode::JUMPDEST; 128];
            code[pc] = push;
            compare(&code);
            compare(&code[..pc + 1]);
            compare(&code[..pc + 1 + usize::from(push - opcode::PUSH1)]);
        }
        let mut chain = [push; 256];
        chain[255] = opcode::JUMPDEST;
        compare(&chain);
    }
    for op in [opcode::DUPN, opcode::SWAPN, opcode::EXCHANGE] {
        for pc in [0, 30, 31, 32, 33, 63, 64] {
            let mut code = [opcode::JUMPDEST; 96];
            code[pc] = op;
            compare(&code);
            compare(&code[..=pc]);
        }
    }
}

#[test]
fn random_programs_match_legacy_analysis() {
    let mut seed = 0xcafe_3141_5926_5358_u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as u8
    };
    compare(&[]);
    for _ in 0..40_000 {
        let mut code = vec![0; usize::from(random()) + usize::from(random())];
        for byte in &mut code {
            let op = random();
            *byte = if random() & 7 == 0 {
                opcode::JUMPDEST
            } else {
                op
            };
        }
        compare(&code);
    }
}

#[test]
fn repeated_far_jumps_recheck_overlapping_push_data() {
    let mut code = vec![opcode::JUMPDEST; 28 * 1024];
    for group in code.chunks_exact_mut(128) {
        group[30] = opcode::PUSH32;
        group[94] = opcode::PUSH1;
    }
    let raw = Bytes::from(code);
    let expected = reference(raw.clone());
    for prewarm in [false, true] {
        let jumps = JumpTable::deferred(raw.clone(), prewarm);
        for group in (0..raw.len()).step_by(128).rev().cycle().take(2048) {
            for pc in [31, 32, 62, 63, 95, 127, 127, 63].map(|offset| group + offset) {
                assert_eq!(jumps.is_valid(pc), expected.is_valid(pc));
            }
        }
    }
}

#[test]
fn serialization_matches_bitmap() {
    let code = Bytes::from(vec![opcode::JUMPDEST; 99]);
    let expected = reference(code.clone());
    let jumps = JumpTable::deferred(code, false);
    assert_eq!(
        serde_json::to_vec(&jumps).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
}
