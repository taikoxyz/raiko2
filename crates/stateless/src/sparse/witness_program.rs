use alloy_primitives::{B256, Bytes};
use evm2::{bytecode::Bytecode, interpreter::op as opcode};
use raiko2_primitives::StatelessValidationError;

const PREWARM: u32 = 1 << 31;

impl super::WitnessCodePool {
    /// Private SP1 length word. The packet cap keeps bit 31 free for a scheduling hint.
    #[must_use]
    pub fn sp1_code_header(code: &[u8]) -> Option<u32> {
        let len = u32::try_from(code.len()).ok().filter(|&n| n < PREWARM)?;
        Some(if should_prewarm_jumps(code) {
            len | PREWARM
        } else {
            len
        })
    }
}

/// The SP1 encoder follows one direct jump into the first 32 bytes before setting the hint.
fn should_prewarm_jumps(code: &[u8]) -> bool {
    let mut remaining = code;
    let mut followed = false;
    while let Some((&op, rest)) = remaining.split_first() {
        remaining = match op {
            opcode::STOP
            | opcode::RETURN
            | opcode::REVERT
            | opcode::SELFDESTRUCT
            | opcode::INVALID => return false,
            opcode::JUMP | opcode::JUMPI => return true,
            opcode::PUSH1..=opcode::PUSH32 => {
                let n = usize::from(op - opcode::PUSH1) + 1;
                let Some((imm, tail)) = rest.split_at_checked(n) else {
                    return false;
                };
                let target = usize::from(imm[n - 1]);
                if !followed
                    && tail.first() == Some(&opcode::JUMP)
                    && target < 32
                    && imm[..n - 1].iter().all(|&b| b == 0)
                    && code.get(target) == Some(&opcode::JUMPDEST)
                {
                    followed = true;
                    &code[target..]
                } else {
                    tail
                }
            }
            _ => rest,
        };
    }
    false
}

pub(super) fn collect(codes: &[Bytes]) -> Result<Vec<(B256, Bytecode)>, StatelessValidationError> {
    let mut entries = Vec::with_capacity(codes.len());
    for frame in codes {
        let Some((header, body)) = frame.split_first_chunk::<4>() else {
            return Err(StatelessValidationError::Custom("missing program size"));
        };
        let word = u32::from_le_bytes(*header);
        let n = (word & !PREWARM) as usize;
        if n > body.len() {
            return Err(StatelessValidationError::Custom("truncated SP1 program"));
        }
        if body.len() != super::WitnessCodePool::sp1_body_len(n)
            || body[n..].iter().any(|&v| v != 0)
        {
            return Err(StatelessValidationError::Custom(
                "invalid SP1 execution padding",
            ));
        }
        // Only the SP1 engine accepts a guarded view. The hash excludes every guard
        // byte and the hint only controls when to compute instruction boundaries.
        #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
        let (hash, code) = {
            let code = Bytecode::from_sp1_frame(frame.slice(4..4 + n + 33), n, word & PREWARM != 0)
                .map_err(|_| StatelessValidationError::Custom("invalid witness bytecode"))?;
            (code.hash_slow(), code)
        };
        #[cfg(not(all(target_os = "zkvm", target_arch = "riscv64")))]
        let (hash, code) = {
            let entry = super::hash_code(&frame.slice(4..4 + n))?;
            if word & PREWARM != 0 {
                let _ = entry.1.legacy_jump_table();
            }
            entry
        };
        entries.push((hash, code));
    }
    Ok(entries)
}
