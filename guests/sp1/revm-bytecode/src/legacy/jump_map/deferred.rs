use super::JumpTable;
use crate::{legacy::analyze_legacy, opcode};
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use primitives::{Bytes, OnceLock};
use std::vec::Vec;

const BLOCK: usize = 32;

// Match analyze_legacy. Only PUSH1..PUSH32 change the jump-map stride.
const fn step(op: u8) -> usize {
    let width = op.wrapping_sub(opcode::PUSH1) as usize;
    if width < 32 {
        width + 2
    } else {
        1
    }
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

pub(super) struct Deferred {
    raw: Bytes,
    starts: OnceLock<Vec<u8>>,
    verified_targets: [AtomicUsize; 4],
    bitmap: OnceLock<JumpTable>,
}

impl Deferred {
    pub(super) fn new(raw: Bytes, prewarm: bool) -> Self {
        let result = Self {
            raw,
            starts: OnceLock::new(),
            verified_targets: [const { AtomicUsize::new(usize::MAX) }; 4],
            bitmap: OnceLock::new(),
        };
        if prewarm {
            result.starts();
        }
        result
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        self.bitmap
            .get_or_init(|| analyze_legacy(self.raw.clone()).0)
            .as_slice()
    }

    fn starts(&self) -> &[u8] {
        self.starts.get_or_init(|| scan(&self.raw))
    }

    #[inline]
    pub(super) fn is_valid(&self, pc: usize) -> bool {
        if self.raw.get(pc) != Some(&opcode::JUMPDEST) {
            return false;
        }
        let block = pc / BLOCK;
        let slot = &self.verified_targets[(pc ^ block) & 3];
        if slot.load(Relaxed) == pc {
            return true;
        }
        let mut at = if block == 0 {
            0
        } else {
            block * BLOCK + self.starts()[block - 1] as usize
        };
        while at < pc {
            at += step(self.raw[at]);
        }
        if at != pc {
            return false;
        }
        slot.store(pc, Relaxed);
        true
    }
}
