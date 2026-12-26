use super::JumpTable;
use crate::{legacy::analyze_legacy, opcode};
use primitives::{Bytes, OnceLock};
use std::vec;

/// CSR of the ZisK circuit that marks the jump destinations of EVM code.
const JUMP_DEST_CSR: u16 = 0x81C;

/// Finds jump destinations with the ZisK circuit, at the first jump into the code.
pub(super) struct Deferred {
    raw: Bytes,
    bitmap: OnceLock<JumpTable>,
}

impl Deferred {
    pub(super) fn new(raw: Bytes, _prewarm: bool) -> Self {
        Self {
            raw,
            bitmap: OnceLock::new(),
        }
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        self.bitmap.get_or_init(|| analyze(&self.raw)).as_slice()
    }

    #[inline]
    pub(super) fn is_valid(&self, pc: usize) -> bool {
        self.raw.get(pc) == Some(&opcode::JUMPDEST) && self.as_slice()[pc / 8] >> (pc % 8) & 1 == 1
    }
}

fn analyze(raw: &Bytes) -> JumpTable {
    if raw.is_empty() || !raw.as_ptr().cast::<u64>().is_aligned() {
        return analyze_legacy(raw.clone()).0;
    }
    let mut words = vec![0u64; raw.len().div_ceil(64)];
    // SAFETY: the code and the bitmap are aligned to 8 bytes, the code is not empty, and the
    // bitmap has one bit for every code byte, rounded up to whole words. The circuit reads the
    // aligned word that holds the last code byte. It ignores the bytes after the code.
    unsafe {
        core::arch::asm!(
            "csrs {port}, {code}",
            "add x0, {bitmap}, {len}",
            port = const JUMP_DEST_CSR,
            code = in(reg) raw.as_ptr(),
            bitmap = in(reg) words.as_mut_ptr(),
            len = in(reg) raw.len(),
            options(nostack, preserves_flags),
        );
    }
    // SAFETY: any initialized `u64` slice is a valid byte slice of eight times the length.
    let bytes = unsafe { core::slice::from_raw_parts(words.as_ptr().cast(), words.len() * 8) };
    JumpTable::from_slice(&bytes[..raw.len().div_ceil(8)], raw.len())
}
