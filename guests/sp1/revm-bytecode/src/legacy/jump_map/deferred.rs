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

// Skip both instructions unless the second byte is immediate data.
static PAIR: [u8; 65536] = {
    let mut table = [0; 65536];
    let mut i = 0;
    while i < table.len() {
        let [a, b] = (i as u16).to_le_bytes();
        let n = step(a);
        table[i] = if n == 1 { 1 + step(b) } else { n } as u8;
        i += 1;
    }
    table
};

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
        self.starts.get_or_init(|| {
            let raw = &self.raw[..];
            let mut starts = Vec::with_capacity(raw.len() / BLOCK);
            let mut pc = 0;
            // Stop at boundary - 1 or later. A pair consumed any earlier
            // cannot skip an opcode in the new block. A pair advances at most
            // 34 bytes, so the saved position is in [boundary-1, boundary+32].
            let mut base = BLOCK - 1;
            while base < raw.len().saturating_sub(1) {
                while pc < base {
                    let word = u16::from_le_bytes([raw[pc], raw[pc + 1]]);
                    pc += PAIR[word as usize] as usize;
                }
                starts.push((pc - base) as u8);
                base += BLOCK;
            }
            starts
        })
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
            block * BLOCK - 1 + self.starts()[block - 1] as usize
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
