//! SP1 jump validation. Only explicit bitmap requests need a full jump table.

use super::{BytecodeInner, BytecodeKind};
use crate::{interpreter::op, once_lock::OnceLock};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const BLOCK: usize = 32;

// Match analyze_legacy. Only PUSH1..PUSH32 change the jump-map stride.
const fn step(op: u8) -> usize {
    let width = op.wrapping_sub(op::PUSH1) as usize;
    if width < 32 { width + 2 } else { 1 }
}

// The bytes to skip after the two bytes `[a, b]`. Entry `2 * word` holds them when `a` starts an
// instruction, entry `2 * word + 1` when `a` is the last immediate byte of a PUSH.
static SKIP: [u8; 1 << 17] = {
    let mut table = [0; 1 << 17];
    let mut word = 0;
    while word < 1 << 16 {
        let [a, b] = (word as u16).to_le_bytes();
        let after_b = (step(b) - 1) as u8;
        table[2 * word] = match step(a) {
            1 => after_b,
            n => (n - 2) as u8,
        };
        table[2 * word + 1] = after_b;
        word += 1;
    }
    table
};

/// Addition that LLVM cannot turn into a shift. SP1 charges less for ADD than for SLL.
#[inline(always)]
fn add(x: usize, y: usize) -> usize {
    #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
    {
        let value;
        // SAFETY: a single wrapping register addition, with no memory effects.
        unsafe {
            core::arch::asm!("add {value}, {x}, {y}", value = lateout(reg) value,
                x = in(reg) x, y = in(reg) y, options(pure, nomem, nostack));
        }
        value
    }
    #[cfg(not(all(target_os = "zkvm", target_arch = "riscv64")))]
    x.wrapping_add(y)
}

/// For each full block, the distance from its end to the next instruction start.
fn scan(raw: &[u8]) -> Vec<u8> {
    if raw.as_ptr().cast::<u16>().is_aligned() {
        scan_pairs::<true>(raw)
    } else {
        scan_pairs::<false>(raw)
    }
}

/// `ALIGNED` says that `raw` starts at an even address, so that one load reads two bytes.
fn scan_pairs<const ALIGNED: bool>(raw: &[u8]) -> Vec<u8> {
    let mut skip = 0;
    let boundaries = raw.as_chunks::<BLOCK>().0.iter().map(|block| {
        macro_rules! pair {
            ($($at:literal)*) => {$(
                if skip < 2 {
                    let word = if ALIGNED {
                        // SAFETY: `block` holds both bytes, and their address is even.
                        unsafe { *block.as_ptr().add($at).cast::<u16>() }
                    } else {
                        u16::from_ne_bytes([block[$at], block[$at + 1]])
                    };
                    let word = usize::from(u16::from_le(word));
                    // SAFETY: `word` has 16 bits and `skip` is 0 or 1.
                    skip = usize::from(unsafe { *SKIP.get_unchecked(add(add(word, word), skip)) });
                } else {
                    skip -= 2;
                }
            )*};
        }
        pair!(0 2 4 6 8 10 12 14 16 18 20 22 24 26 28 30);
        skip as u8
    });
    boundaries.collect()
}

#[derive(Debug)]
pub(super) struct Deferred {
    starts: OnceLock<Vec<u8>>,
    verified_targets: [AtomicUsize; 4],
}

impl Deferred {
    pub(super) const fn new() -> Self {
        Self {
            starts: OnceLock::new(),
            verified_targets: [const { AtomicUsize::new(usize::MAX) }; 4],
        }
    }
}

impl BytecodeInner {
    pub(super) fn starts(&self) -> &[u8] {
        self.deferred.starts.get_or_init(|| scan(&self.bytecode[..self.original_len]))
    }

    #[inline]
    pub(crate) fn is_valid_jumpdest(&self, pc: usize) -> bool {
        if pc >= self.original_len || self.kind != BytecodeKind::Legacy {
            return false;
        }
        if let Some(table) = self.jump_table.get() {
            return table.is_valid(pc);
        }
        let raw = &self.bytecode[..self.original_len];
        if raw[pc] != op::JUMPDEST {
            return false;
        }
        let block = pc / BLOCK;
        let slot = &self.deferred.verified_targets[(pc ^ block) & 3];
        if slot.load(Relaxed) == pc {
            return true;
        }
        let mut at = if block == 0 { 0 } else { block * BLOCK + self.starts()[block - 1] as usize };
        while at < pc {
            at += step(raw[at]);
        }
        if at != pc {
            return false;
        }
        slot.store(pc, Relaxed);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::op;
    use crate::{
        bytecode::{Bytecode, BytecodeDecodeError, analyze_legacy},
        interpreter::BytecodeRef,
    };
    use alloy_primitives::{Address, Bytes, keccak256};

    #[test]
    fn deferred_jumps_match_full_analysis() {
        for opcode in (op::PUSH1..=op::PUSH32).chain([op::DUPN, op::SWAPN, op::EXCHANGE]) {
            for offset in 0..64 {
                let mut raw = [op::JUMPDEST; 128];
                raw[offset] = opcode;
                raw[99] = op::PUSH32; // Truncated PUSH with apparent destinations in its data.
                let expected = analyze_legacy(&raw);
                for (start, prewarm) in [(0, true), (1, false)] {
                    let frame =
                        Bytes::from([&[0][..start], &raw, &[0; 33]].concat()).slice(start..);
                    let ptr = frame.as_ptr();
                    let code = Bytecode::from_sp1_frame(frame, raw.len(), prewarm).unwrap();
                    assert_eq!(code.bytes().as_ptr(), ptr);
                    let view = BytecodeRef::new(&code);
                    assert!(!view.is_valid_jumpdest(usize::MAX));
                    for pc in (0..code.bytes().len()).rev() {
                        assert_eq!(view.is_valid_jumpdest(pc), expected.is_valid(pc));
                    }
                    assert_eq!(code.legacy_jump_table().unwrap(), &expected);
                    for pc in 0..code.bytes().len() {
                        assert_eq!(view.is_valid_jumpdest(pc), expected.is_valid(pc));
                    }
                }
            }
        }
    }

    #[test]
    fn create_and_near_jumps_skip_the_index() {
        let code = Bytecode::new_legacy(Bytes::from([op::JUMPDEST; 65]));
        let view = BytecodeRef::new(&code);
        assert!(view.is_valid_jumpdest(31));
        assert!(!view.is_valid_jumpdest(65));
        assert!(code.inner().deferred.starts.get().is_none());
        assert!(view.is_valid_jumpdest(64));
        assert!(code.inner().deferred.starts.get().is_some());
        assert!(code.inner().jump_table.get().is_none());
    }

    #[test]
    fn frame_checks_padding_and_decodes_only_the_original_bytes() {
        for (frame, len) in [([0; 33], 1), ([0; 33], usize::MAX), ([1; 33], 0)] {
            assert_eq!(
                Bytecode::from_sp1_frame(frame.into(), len, true),
                Err(BytecodeDecodeError::InvalidSp1Padding),
            );
        }
        let delegated = Bytecode::new_eip7702(Address::repeat_byte(op::JUMPDEST));
        for raw in [
            Bytes::new(),
            Bytes::from([0; 34]),
            delegated.original_bytes(),
            Bytes::from([0xef, 1]),
            Bytes::from([&[0xef, 1, 1][..], &[0; 20]].concat()),
        ] {
            let frame = Bytes::from([raw.as_ref(), &[0; 33]].concat());
            let result = Bytecode::from_sp1_frame(frame, raw.len(), true);
            assert_eq!(result, Bytecode::new_raw_checked(raw.clone()));
            if let Ok(code) = result {
                assert_eq!(code.hash_slow(), keccak256(&raw));
                assert_eq!(code.len(), raw.len());
                assert_eq!(code.is_eip7702(), raw == delegated.original_bytes());
                assert!(!BytecodeRef::new(&code).is_valid_jumpdest(3));
            }
        }
    }
}
