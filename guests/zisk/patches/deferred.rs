//! ZisK fills evm2's jump table on the first jump or prewarm request.
use super::{BytecodeInner, BytecodeKind, JumpTable, analyze_legacy};
use crate::interpreter::op;
use alloc::vec;

#[derive(Debug)]
pub(super) struct Deferred;

impl Deferred {
    pub(super) const fn new() -> Self {
        Self
    }

    fn analyze(&self, raw: &[u8]) -> JumpTable {
        if raw.is_empty() || !raw.as_ptr().cast::<u64>().is_aligned() {
            return analyze_legacy(raw);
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
}

impl BytecodeInner {
    pub(super) fn starts(&self) -> &JumpTable {
        self.jump_table
            .get_or_init(|| self.deferred.analyze(&self.bytecode[..self.original_len]))
    }

    #[inline]
    pub(crate) fn is_valid_jumpdest(&self, pc: usize) -> bool {
        pc < self.original_len
            && self.kind == BytecodeKind::Legacy
            && self.bytecode[pc] == op::JUMPDEST
            && self.starts().is_valid(pc)
    }
}

const JUMP_DEST_CSR: u16 = 0x81C;
